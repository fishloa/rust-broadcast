//! `transmux` command-line packager — the any-to-any hub as a CLI (issue #482).
//!
//! Drives the existing streaming demux stages ([`StreamingTsDemux`],
//! [`Mp4Demux`], [`StreamingFlvDemux`], [`StreamingPsDemux`], [`MatroskaDemux`]) into the
//! existing mux stages ([`CmafMuxStage`], [`StreamingTsHlsSegmenter`],
//! [`DashPackager`], [`ProgressiveMuxStage`], [`TsMuxStage`], [`MkvMuxStage`],
//! [`FlvMuxStage`], [`SmoothSegmenter`], [`LlHlsSegmenter`]) as
//! `MuxOutput` arrives. It writes **no** new demux/mux logic — it is a
//! front-end that autodetects the input container, streams it through the hub,
//! and writes the chosen output. Samples are merged by decode time as the
//! hub's decode-order interleave does, so a streamed output is the same bytes
//! the former whole-input path produced.
//!
//! Follows the workspace CLI standard (see `docs/CLI-STANDARD.md`): `clap`
//! derive, named flags (a single obvious positional `<IN>` input), auto
//! `--help`/`--version`, human output to stdout / diagnostics to stderr, exit `0`
//! on success and non-zero on error.
//!
//! ```text
//! transmux in.ts  -o out.cmaf   -f cmaf
//! transmux in.mp4 -o out.m3u8   -f hls   --segment-duration 4
//! transmux in.ts  -o out.m3u8   -f ts-hls
//! transmux in.webm -o out.mp4   -f progressive
//! transmux in.ts  -o out.mkv
//! transmux in.ts  -o out.flv
//! transmux in.ts  -o out.ismc   --segment-duration 2
//! transmux in.ts  -o out.m3u8   -f ll-hls
//! ```
//!
//! Only this module (and `main.rs`) is `std`; the library stays `no_std`.

use broadcast_core::ids::TrackId;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::Timescale;

use crate::UnitLossPolicy;
use crate::dash::DashPackager;
use crate::data_identity::{DataIdentityMap, DataIdentityStage};
use crate::flv::{FlvError, FlvMuxStage};
use crate::flv_stream::StreamingFlvDemux;
use crate::ir::{CodecConfig, DataCarriage, DataIdentity, DemuxEvent, Sample, TrackSpec};
use crate::ll_hls::{LlHlsSegmenter, LlHlsStageOutput};
use crate::matroska_demux::{IR_TIMESCALE, MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use crate::media::{CmafMuxStage, FragmentCut, TimelineOrigin};
use crate::mkv_mux::MkvMuxStage;
use crate::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use crate::mux_stage::{
    InterleaveLimits, InterleaveOrder, InterleaveStage, MuxChain, MuxInput, MuxOutput, SegmentOut,
    TrackPart,
};
use crate::pipeline::{FragmentTrackData, build_init_segment, build_media_segment};
use crate::plan_pass::PlanPass;
use crate::progressive::ProgressiveMuxStage;
use crate::ps_demux::{PsDemuxLimits, StreamingPsDemux};
use crate::rebase::{RebaseOrigin, RebaseStage};
use crate::segment_log::{PeriodBoundary, SegmentSummaryLog};
use crate::segmenter::{MediaClock, PendingLimits, Segmenter, choose_anchor};
use crate::smooth::{SmoothOrigin, SmoothPackager, SmoothSegmenter};
use crate::ts_demux::{StreamingTsDemux, TsDemuxLimits};
use crate::ts_hls::StreamingTsHlsSegmenter;
use crate::ts_mux::{DEFAULT_PSI_INTERVAL, TsMuxStage};
#[cfg(feature = "cenc")]
use isobmff::box_types::KEY_ID_LEN;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Container detection is delegated to `container-probe` (issue #960, audit
// r05-W29).
// ---------------------------------------------------------------------------
//
// An earlier `detect_container` here matched fixed byte offsets (a `0x47` at
// offset 0 *and* 188, a fourcc at offset 4, the EBML magic at 0). That silently
// missed a 192-byte M2TS capture and any capture that starts mid-packet, and it
// duplicated work `container-probe` was written to do properly — a stride×phase
// lattice search over 188/192/204/208, structural scoring, and an explicit
// `Insufficient` ("read more") answer instead of a guess. `container-probe` is a
// `cli`-only optional dependency, so this detection is available exactly where
// it is used: the `transmux` binary, never the `no_std` library.

/// The deployment profile every limit of this binary is sized for: a packager
/// handed whole multiplexes.
const PROFILE: broadcast_core::Profile = broadcast_core::Profile::Headend;

/// The hostile-input caps this binary reads MP4 and HEIF under.
fn isobmff_limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(PROFILE)
}

/// What every segmenter the CLI builds may hold un-cut per track.
fn pending_limits() -> PendingLimits {
    PendingLimits::for_profile(PROFILE)
}

/// The PCR fill and audio catch-up of the TS and TS-HLS outputs.
fn ts_hls_timings() -> crate::TsHlsTimings {
    crate::TsHlsTimings::for_profile(PROFILE)
}

/// What the decode-order interleave holds before it releases out of order.
fn interleave_limits() -> InterleaveLimits {
    InterleaveLimits::for_profile(PROFILE)
}

/// The bounds the CLI's FLV demuxer runs under.
fn flv_limits() -> crate::FlvDemuxLimits {
    crate::FlvDemuxLimits::for_profile(PROFILE)
}

/// The CLI's Transport Stream bounds.
fn ts_demux_limits() -> TsDemuxLimits {
    TsDemuxLimits::for_profile(PROFILE)
}

/// The CLI's Program Stream bounds.
fn ps_demux_limits() -> PsDemuxLimits {
    PsDemuxLimits::for_profile(PROFILE)
}

/// Default segment duration in seconds when `--segment-duration` is omitted.
const DEFAULT_SEGMENT_DURATION_SECS: u32 = 6;

/// What the `transmux` binary lets its TS muxer hold back while the PCR track
/// is silent: 64 MiB, its own documented default.
const TS_MUX_HELD_LIMIT_BYTES: u64 = 64 << 20;

/// The most one Matroska `Cluster` spans.
const MKV_CLUSTER_SPAN: Duration = Duration::from_secs(5);
/// The part target of the LL-HLS output (`#EXT-X-PART-INF:PART-TARGET`), cut
/// down to the segment target when that is shorter.
const LL_HLS_PART_TARGET: Duration = Duration::from_millis(500);
/// `PART-HOLD-BACK` as a multiple of the part target (RFC 8216bis §4.4.3.8
/// requires at least three).
const LL_HLS_PART_HOLD_BACK_TARGETS: f64 = 3.0;
/// Chunks per segment in the LL-DASH profile: the chunk is half a segment.
const LL_DASH_CHUNKS_PER_SEGMENT: u32 = 2;
/// Hex digits in the KID half of a `--key` argument.
#[cfg(feature = "cenc")]
const KEY_ID_HEX_LEN: usize = KEY_ID_LEN * 2;

/// Default LL-DASH target latency in milliseconds (`Latency@target`), used when
/// `--ll` selects the DASH low-latency profile.
const LL_DASH_LATENCY_TARGET: Duration = Duration::from_secs(3);

/// `MPD@minBufferTime` the packager CLI declares in every MPD it writes.
const DASH_MIN_BUFFER_TIME: Duration = Duration::from_secs(2);
/// The wall-clock length of one interleaved progressive chunk — half a second.
///
/// An interleaved file lets a player that can only read strictly forward start
/// decoding as soon as it has the first chunk of every track; one chunk per
/// track (what this CLI wrote before, audit r05-W25) means downloading
/// essentially the whole video track before the first audio sample arrives, so
/// fast start bought nothing on a simple HTTP-progressive client. Half a second
/// is the usual trade (chunk headers are 4-8 bytes per chunk).
const PROGRESSIVE_INTERLEAVE_MILLIS: u32 = 500;
/// `#EXT-X-VERSION` for the CMAF-HLS playlist: 7 is the floor for the
/// `#EXT-X-MAP` tag on an fMP4 playlist (RFC 8216 §7).
const HLS_CMAF_VERSION: u8 = 7;
/// The Media Initialization Section file the CMAF-HLS playlist's `#EXT-X-MAP`
/// points at, written beside the segments.
const HLS_INIT_FILE: &str = "init.mp4";

/// The current UTC time as an ISO-8601 `YYYY-MM-DDThh:mm:ssZ` string, for
/// `MPD@availabilityStartTime`.
///
/// The CLI cannot know the moment the stream *starts*, but a `dynamic` MPD whose
/// `availabilityStartTime` is the epoch (the previous placeholder) puts the live
/// edge 56 years in the past, so every player computes a segment number that
/// does not exist and the output is unplayable by construction (audit r05-W29).
/// "Now at packaging time" is the honest choice for a file-based CLI: the media
/// segments this run writes are available from roughly then.
fn availability_start_time_now() -> String {
    availability_start_time(jiff::Timestamp::now().as_second())
}

/// `YYYY-MM-DDThh:mm:ssZ` for `unix_secs` (whole seconds, UTC); an instant
/// outside `jiff`'s range falls back to the epoch rather than panicking.
fn availability_start_time(unix_secs: i64) -> String {
    let ts = jiff::Timestamp::from_second(unix_secs).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    // `Instant`'s Display is RFC 3339 UTC with a `Z` and, for a whole-second
    // instant, no fractional digits.
    format!("{ts}")
}

#[cfg(test)]
mod cli_error_display_tests {
    use super::CliError;
    use std::error::Error as _;

    #[test]
    fn every_variant_renders_its_text_and_chains_no_source() {
        let cases = [
            (
                CliError::Io(std::io::Error::other("disk gone")),
                "i/o error: disk gone",
            ),
            (
                CliError::Transmux(crate::Error::BoxSizeUnderflow {
                    size: 4,
                    header_size: 8,
                }),
                "transmux error: box size 4 is smaller than header (8 bytes)",
            ),
            (
                CliError::UnknownContainer,
                "unknown input container: leading bytes match no supported format (MPEG-TS, MP4/CMAF, MPEG-PS, WebM, FLV)",
            ),
            (
                CliError::UnsupportedContainer("MXF"),
                "unsupported input container MXF: this CLI demuxes MPEG-TS, MP4/CMAF, MPEG-PS, WebM/Matroska and FLV",
            ),
            (
                CliError::UtcTimingNeedsLl,
                "--utc-timing-url needs --ll (MPD/UTCTiming is emitted only for the low-latency DASH profile)",
            ),
            (
                CliError::UndeterminedFormat,
                "output format not given and not inferable from the output extension; pass -f/--format",
            ),
            (
                CliError::NoTracksSelected,
                "the --tracks selection matched no tracks in the input",
            ),
            (
                CliError::BadKey("k".to_string()),
                "invalid --key (k): expected <32-hex-KID>:<32-hex-key>",
            ),
            (
                CliError::ProgressiveNeedsSeekableOutput,
                "progressive MP4 output must be a seekable file, not standard output",
            ),
            (
                CliError::ManifestToStdout,
                "an HLS/DASH/Smooth manifest needs a file output path; its segments are written beside it",
            ),
            (
                CliError::Flv(crate::flv::FlvError::UnsupportedCodec { codec: "AC-3" }),
                "flv mux: codec AC-3 has no FLV carriage in this crate (only AVC + AAC)",
            ),
            (
                CliError::BadDataIdentity("4=ts".to_string()),
                "invalid --data-identity (4=ts): expected <track>=ts:<stream_type>[:<descriptors-hex>] | mp4:<handler>:<sample-entry-hex> | matroska:<codec_id>[:<codec-private-hex>]",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
            assert!(error.source().is_none(), "{text}");
        }
    }
}

#[cfg(test)]
mod all_variants_tests {
    use super::{Container, FormatArg, OutputFormat};
    use clap::ValueEnum;

    #[test]
    fn container_all_lists_every_variant() {
        for container in Container::ALL {
            match container {
                Container::MpegTs
                | Container::Mp4
                | Container::MpegPs
                | Container::WebM
                | Container::Flv => {}
            }
        }
        for probe in [
            Container::MpegTs,
            Container::Mp4,
            Container::MpegPs,
            Container::WebM,
            Container::Flv,
        ] {
            assert!(Container::ALL.contains(&probe), "{probe} missing from ALL");
        }
    }

    #[test]
    fn output_format_all_matches_the_flag_values() {
        let from_flags: Vec<OutputFormat> = FormatArg::value_variants()
            .iter()
            .map(|arg| OutputFormat::from(*arg))
            .collect();
        assert_eq!(from_flags, OutputFormat::ALL);
    }
}

#[cfg(test)]
mod availability_start_time_tests {
    use super::availability_start_time;

    #[test]
    fn formats_whole_seconds_utc_with_a_z_suffix() {
        assert_eq!(availability_start_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(availability_start_time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(
            availability_start_time(1_700_000_000),
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(
            availability_start_time(4_107_542_400),
            "2100-03-01T00:00:00Z"
        );
        assert_eq!(availability_start_time(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn out_of_range_seconds_clamp_to_the_epoch_not_a_panic() {
        assert_eq!(availability_start_time(i64::MAX), "1970-01-01T00:00:00Z");
    }
}

// ---------------------------------------------------------------------------
// Detected container + output format
// ---------------------------------------------------------------------------

/// The input container as recognised by [`detect_container`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Container {
    /// MPEG-2 Transport Stream → [`StreamingTsDemux`].
    MpegTs,
    /// ISO-BMFF fragmented MP4 / CMAF → [`Mp4Demux`].
    Mp4,
    /// MPEG Program Stream → [`StreamingPsDemux`].
    MpegPs,
    /// WebM / Matroska (EBML) → [`MatroskaDemux`].
    WebM,
    /// FLV (Flash Video) → [`StreamingFlvDemux`].
    Flv,
}

impl Container {
    /// Every input container this CLI demuxes.
    pub const ALL: &'static [Container] = &[
        Container::MpegTs,
        Container::Mp4,
        Container::MpegPs,
        Container::WebM,
        Container::Flv,
    ];

    /// Spec/label token for the container, per the #204 label convention.
    pub fn name(&self) -> &'static str {
        match self {
            Container::MpegTs => "mpeg-ts",
            Container::Mp4 => "mp4",
            Container::MpegPs => "mpeg-ps",
            Container::WebM => "webm",
            Container::Flv => "flv",
        }
    }
}

broadcast_core::impl_spec_display!(Container);

/// The output packaging format selected by `-f/--format` (or inferred from the
/// output path extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputFormat {
    /// CMAF/fMP4 single init+media segment → [`CmafMuxStage`].
    Cmaf,
    /// CMAF-HLS media playlist (`.m3u8`) → CMAF segments via [`Segmenter`].
    Hls,
    /// Classic HLS with MPEG-2 TS media segments →
    /// [`StreamingTsHlsSegmenter`].
    TsHls,
    /// DASH MPD manifest → [`DashPackager`].
    Dash,
    /// MPEG-2 Transport Stream → [`TsMuxStage`].
    Ts,
    /// Progressive single-file MP4 → [`ProgressiveMuxStage`].
    Progressive,
    /// Matroska file → [`MkvMuxStage`].
    Mkv,
    /// FLV file → [`FlvMuxStage`].
    Flv,
    /// Smooth Streaming client manifest and fragments → [`SmoothSegmenter`]
    /// and [`SmoothPackager`].
    Smooth,
    /// Low-Latency HLS: a media playlist with `#EXT-X-PART` lines, the
    /// part files and the whole segments → [`LlHlsSegmenter`].
    LlHls,
}

impl OutputFormat {
    /// Every output format this CLI writes.
    pub const ALL: &'static [OutputFormat] = &[
        OutputFormat::Cmaf,
        OutputFormat::Hls,
        OutputFormat::TsHls,
        OutputFormat::Dash,
        OutputFormat::Ts,
        OutputFormat::Progressive,
        OutputFormat::Mkv,
        OutputFormat::Flv,
        OutputFormat::Smooth,
        OutputFormat::LlHls,
    ];

    /// Spec/label token for the format, per the #204 label convention.
    pub fn name(&self) -> &'static str {
        match self {
            OutputFormat::Cmaf => "cmaf",
            OutputFormat::Hls => "hls",
            OutputFormat::TsHls => "ts-hls",
            OutputFormat::Dash => "dash",
            OutputFormat::Ts => "ts",
            OutputFormat::Progressive => "progressive",
            OutputFormat::Mkv => "mkv",
            OutputFormat::Flv => "flv",
            OutputFormat::Smooth => "smooth",
            OutputFormat::LlHls => "ll-hls",
        }
    }

    /// Infer an output format from a file-name extension. Returns `None` for
    /// extensions that do not map to exactly one format.
    fn from_extension(ext: &str) -> Option<Self> {
        // Match on the lowercased extension. `.cmaf`/`.m4s`/`.mp4` are ambiguous
        // between several fMP4 flavours, so we pick the most specific mapping:
        // `.m3u8` is HLS, `.mpd` is DASH, `.ts` is a raw TS mux, `.cmaf` is CMAF,
        // a plain `.mp4` is a progressive single file, `.mkv` is Matroska,
        // `.flv` is FLV and `.ismc` is a Smooth Streaming client manifest.
        // LL-HLS shares `.m3u8` with HLS and is only chosen with `-f ll-hls`.
        match ext.to_ascii_lowercase().as_str() {
            "m3u8" => Some(OutputFormat::Hls),
            "mpd" => Some(OutputFormat::Dash),
            "ts" => Some(OutputFormat::Ts),
            "cmaf" | "m4s" => Some(OutputFormat::Cmaf),
            "mp4" | "m4v" => Some(OutputFormat::Progressive),
            "mkv" => Some(OutputFormat::Mkv),
            "flv" => Some(OutputFormat::Flv),
            "ismc" => Some(OutputFormat::Smooth),
            _ => None,
        }
    }
}

broadcast_core::impl_spec_display!(OutputFormat);

// ---------------------------------------------------------------------------
// clap Args (derive)
// ---------------------------------------------------------------------------

/// An any-to-any media container packager: autodetect the input container, run
/// it through the neutral hub IR, and write the chosen output format.
#[derive(clap::Parser)]
#[command(name = "transmux", version, about, long_about = None)]
pub struct Args {
    /// Input media file (the container is autodetected from its leading bytes).
    /// May be given positionally or with `-i/--input`; `-` reads standard
    /// input, which cannot be the source of the two-pass progressive MP4.
    #[arg(value_name = "IN", required_unless_present = "input")]
    pub in_positional: Option<PathBuf>,

    /// Input media file (alternative to the positional `<IN>`).
    #[arg(
        short = 'i',
        long = "input",
        value_name = "PATH",
        conflicts_with = "in_positional"
    )]
    pub input: Option<PathBuf>,

    /// Output path (a file for CMAF/TS/progressive/MKV/FLV, or the
    /// playlist/manifest path for HLS/LL-HLS/DASH/Smooth, whose segments,
    /// parts and fragments are written beside it).
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    pub output: PathBuf,

    /// Output format. If omitted, it is inferred from the output path extension
    /// (`.m3u8`→hls, `.mpd`→dash, `.ts`→ts, `.cmaf`→cmaf, `.mp4`→progressive,
    /// `.mkv`→mkv, `.flv`→flv, `.ismc`→smooth); `ll-hls` is chosen only here.
    #[arg(short = 'f', long = "format", value_enum)]
    pub format: Option<FormatArg>,

    /// Target media-segment duration in seconds (HLS/DASH/CMAF segmentation).
    #[arg(long = "segment-duration", value_name = "SECS", default_value_t = 6)]
    pub segment_duration: u32,

    /// Emit a low-latency variant where the selected format supports it
    /// (currently LL-DASH: chunked `SegmentTemplate` with an
    /// `availabilityTimeOffset`). Ignored by formats without a low-latency mode.
    #[arg(long = "ll")]
    pub ll: bool,

    /// DASH only: advertise `MPD/UTCTiming` (ISO/IEC 23009-1 §5.8.4.11) whose
    /// `@value` is this URL, read for wall-clock UTC via its HTTP `Date:`
    /// header. Omitted by default, so an offline artefact names no time source.
    #[arg(long = "utc-timing-url", value_name = "URL")]
    pub utc_timing_url: Option<String>,

    /// Restrict the output to these track IDs (comma-separated, e.g.
    /// `--tracks 1,2`). Default: all tracks.
    #[arg(long = "tracks", value_name = "IDS", value_delimiter = ',')]
    pub tracks: Vec<u32>,

    /// Decrypt CENC-protected input before packaging (requires the `cenc`
    /// feature). Supply content keys with repeated `--key <kid-hex>:<key-hex>`.
    #[cfg(feature = "cenc")]
    #[arg(long = "decrypt")]
    pub decrypt: bool,

    /// A CENC content key as `<16-byte-KID-hex>:<16-byte-key-hex>` (repeatable).
    /// Only meaningful with `--decrypt`.
    #[cfg(feature = "cenc")]
    #[arg(long = "key", value_name = "KID:KEY")]
    pub keys: Vec<String>,

    /// Map a data track's container identity for the output (repeatable):
    /// `ts:<stream_type>[:<descriptors-hex>]`,
    /// `mp4:<handler>:<sample-entry-hex>` or
    /// `matroska:<codec_id>[:<codec-private-hex>]`. Without a mapping a data
    /// track keeps its own identity and a muxer of another family refuses it.
    #[arg(long = "data-identity", value_name = "TRACK=SPEC")]
    pub data_identity: Vec<String>,

    /// What becomes of an MPEG-TS access unit that lost packets or ended short
    /// of its declared length: `drop` (the default) drops and reports it,
    /// `deliver-flagged` delivers it with its sample marked damaged. Applies to
    /// transport-stream input only.
    #[arg(long = "damaged-units", value_name = "POLICY", default_value = "drop")]
    pub damaged_units: UnitLossPolicy,
}

/// Hand-written: a derived `Debug` would print `keys` (raw `<KID>:<key>`
/// strings) verbatim, so a `dbg!`/panic message of `Args` would write
/// content keys to logs. Every other field is printed as-is; `keys` is
/// printed with each entry redacted down to its KID half via
/// `redact_key_spec` (a KID is not secret, the key half is).
impl fmt::Debug for Args {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("Args");
        d.field("in_positional", &self.in_positional)
            .field("input", &self.input)
            .field("output", &self.output)
            .field("format", &self.format)
            .field("segment_duration", &self.segment_duration)
            .field("ll", &self.ll)
            .field("tracks", &self.tracks)
            .field("data_identity", &self.data_identity)
            .field("damaged_units", &self.damaged_units);
        #[cfg(feature = "cenc")]
        {
            d.field("decrypt", &self.decrypt);
            let redacted_keys: Vec<String> = self.keys.iter().map(|s| redact_key_spec(s)).collect();
            d.field("keys", &redacted_keys);
        }
        d.finish()
    }
}

/// Redact a raw `--key` argument down to its (non-secret) KID half:
/// `<kid-hex>:<redacted>` when the argument's first `:`-separated field
/// parses as 32 hex characters, or just the argument's length otherwise.
/// Never returns the key half, and never the original string verbatim —
/// even a malformed argument (bad KID half) could still carry a decodable
/// key half after the `:`.
#[cfg(feature = "cenc")]
fn redact_key_spec(spec: &str) -> String {
    let kid_part = spec.split_once(':').map(|(k, _)| k).unwrap_or(spec);
    let is_kid_hex =
        kid_part.len() == KEY_ID_HEX_LEN && kid_part.bytes().all(|b| b.is_ascii_hexdigit());
    if is_kid_hex {
        format!("{kid_part}:<redacted>")
    } else {
        format!("<{}-byte argument>", spec.len())
    }
}

/// clap `ValueEnum` mirror of [`OutputFormat`] (kebab-case flag values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[non_exhaustive]
pub enum FormatArg {
    /// CMAF/fMP4 single init+media segment.
    Cmaf,
    /// CMAF-HLS media playlist.
    Hls,
    /// Classic HLS with MPEG-2 TS segments.
    #[value(name = "ts-hls")]
    TsHls,
    /// DASH MPD manifest.
    Dash,
    /// MPEG-2 Transport Stream.
    Ts,
    /// Progressive single-file MP4.
    Progressive,
    /// Matroska file.
    Mkv,
    /// FLV file.
    Flv,
    /// Smooth Streaming client manifest plus fragments.
    Smooth,
    /// Low-Latency HLS playlist, parts and segments.
    #[value(name = "ll-hls")]
    LlHls,
}

impl From<FormatArg> for OutputFormat {
    fn from(a: FormatArg) -> Self {
        match a {
            FormatArg::Cmaf => OutputFormat::Cmaf,
            FormatArg::Hls => OutputFormat::Hls,
            FormatArg::TsHls => OutputFormat::TsHls,
            FormatArg::Dash => OutputFormat::Dash,
            FormatArg::Ts => OutputFormat::Ts,
            FormatArg::Progressive => OutputFormat::Progressive,
            FormatArg::Mkv => OutputFormat::Mkv,
            FormatArg::Flv => OutputFormat::Flv,
            FormatArg::Smooth => OutputFormat::Smooth,
            FormatArg::LlHls => OutputFormat::LlHls,
        }
    }
}

// ---------------------------------------------------------------------------
// CLI error type (std-only; carries dynamic context the library Error can't)
// ---------------------------------------------------------------------------

/// Errors surfaced by the CLI front-end. Wraps I/O, the library
/// [`Error`](crate::Error), and CLI-specific conditions (unknown container,
/// missing format, bad key). Never panics on bad input — always returns `Err`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CliError {
    /// Reading the input or writing the output failed.
    #[error("i/o error: {0}")]
    Io(std::io::Error),
    /// A demux or mux spoke rejected the media.
    #[error("transmux error: {0}")]
    Transmux(crate::Error),
    /// The FLV muxer refused the media.
    #[error("flv mux: {0}")]
    Flv(FlvError),
    /// The input container could not be recognised from its leading bytes.
    #[error(
        "unknown input container: leading bytes match no supported format (MPEG-TS, MP4/CMAF, MPEG-PS, WebM, FLV)"
    )]
    UnknownContainer,
    /// The prober identified a container this CLI has no demuxer for.
    #[error(
        "unsupported input container {0}: this CLI demuxes MPEG-TS, MP4/CMAF, MPEG-PS, WebM/Matroska and FLV"
    )]
    UnsupportedContainer(&'static str),
    /// `--utc-timing-url` was given without `--ll`. `MPD/UTCTiming` is modelled
    /// only on the low-latency packager, so the flag would otherwise be dropped
    /// silently.
    #[error(
        "--utc-timing-url needs --ll (MPD/UTCTiming is emitted only for the low-latency DASH profile)"
    )]
    UtcTimingNeedsLl,
    /// No `-f/--format` was given and none could be inferred from the output
    /// path extension.
    #[error(
        "output format not given and not inferable from the output extension; pass -f/--format"
    )]
    UndeterminedFormat,
    /// The requested track-ID selection left no tracks.
    #[error("the --tracks selection matched no tracks in the input")]
    NoTracksSelected,
    /// A `--key` argument was malformed. Carries `redact_key_spec`'s
    /// output, never the raw argument — the key half must never reach an
    /// error message, `Display`, or (this enum derives `Debug`) a `dbg!`.
    #[error("invalid --key ({0}): expected <32-hex-KID>:<32-hex-key>")]
    BadKey(String),
    /// Progressive MP4 writes at offsets fixed by its sample plan, so its
    /// output must be a seekable file; standard output is not.
    #[error("progressive MP4 output must be a seekable file, not standard output")]
    ProgressiveNeedsSeekableOutput,
    /// A manifest's media segments are files written beside the manifest, so
    /// the manifest itself cannot go to standard output.
    #[error(
        "an HLS/DASH/Smooth manifest needs a file output path; its segments are written beside it"
    )]
    ManifestToStdout,
    /// [`run_seekable_with`] was given a progressive output, which replays the
    /// input against a recorded sample plan and so cannot take a transform.
    #[error("progressive MP4 output replays the input and cannot take a transform")]
    TransformNeedsReplayableInput,
    /// A `--data-identity` argument was malformed or named a bad track.
    #[error(
        "invalid --data-identity ({0}): expected <track>=ts:<stream_type>[:<descriptors-hex>] | mp4:<handler>:<sample-entry-hex> | matroska:<codec_id>[:<codec-private-hex>]"
    )]
    BadDataIdentity(String),
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::Io(e)
    }
}

impl From<FlvError> for CliError {
    fn from(e: FlvError) -> Self {
        CliError::Flv(e)
    }
}

impl From<crate::Error> for CliError {
    fn from(e: crate::Error) -> Self {
        CliError::Transmux(e)
    }
}

/// CLI result alias.
pub type CliResult<T> = Result<T, CliError>;

// ---------------------------------------------------------------------------
// Autodetect
// ---------------------------------------------------------------------------

/// Recognise the input container from its leading bytes, via
/// [`container_probe::probe`] (issue #960).
///
/// Every format this CLI can demux maps to exactly one
/// [`container_probe::Format`]; anything the prober identifies but this CLI has
/// no demuxer for (MXF, WAV, Ogg, ADTS, MP3, Annex B) is reported as
/// [`CliError::UnsupportedContainer`], and an inconclusive probe (the
/// `Insufficient`/`Ambiguous`/`Unknown` outcomes) as
/// [`CliError::UnknownContainer`] — never a guess.
///
/// # Errors
/// [`CliError::UnsupportedContainer`] / [`CliError::UnknownContainer`].
pub fn detect_container(data: &[u8]) -> CliResult<Container> {
    let format = match container_probe::probe(data) {
        container_probe::Probe::Identified { format, .. } => format,
        // A tie or an inconclusive read is not a decision: the caller (or a
        // user) must supply the format explicitly.
        _ => return Err(CliError::UnknownContainer),
    };
    container_from_format(format)
}

/// Map a probed format to the demuxer this CLI drives for it.
fn container_from_format(format: container_probe::Format) -> CliResult<Container> {
    use container_probe::Format;
    match format {
        Format::MpegTs => Ok(Container::MpegTs),
        Format::Isobmff => Ok(Container::Mp4),
        Format::MpegPs => Ok(Container::MpegPs),
        Format::WebM => Ok(Container::WebM),
        Format::Flv => Ok(Container::Flv),
        // Matroska and WebM are one EBML family (WebM is a Matroska profile),
        // so both map to the one Matroska stage.
        Format::Matroska => Ok(Container::WebM),
        other => Err(CliError::UnsupportedContainer(other.name())),
    }
}

// ---------------------------------------------------------------------------
// Core: streamed input → demux stage → decode-order interleave → mux stage
// ---------------------------------------------------------------------------

/// Default movie (`mvhd`) timescale for a container that does not declare one.
const DEFAULT_MOVIE_TIMESCALE: u32 = 1_000;
/// Bytes read from an input per feed.
const READ_CHUNK_BYTES: usize = 256 * 1024;
/// Sample bytes buffered from a forward-only FLV before its track set is taken
/// as settled (FLV declares no track set up front).
const FLV_TRACK_SETTLE_BYTES: u64 = 1024 * 1024;

/// Options for a run (decoupled from clap and I/O): the streaming entry points
/// [`run_seekable`], [`run_seekable_with`] and [`run_forward`] take them.
#[derive(Debug, Clone)]
pub struct Opts {
    /// The output packaging format.
    pub format: OutputFormat,
    /// Target segment duration in seconds.
    pub segment_duration: u32,
    /// Low-latency mode where supported.
    pub low_latency: bool,
    /// `MPD/UTCTiming@value` for DASH output (ISO/IEC 23009-1 §5.8.4.11): the
    /// URL whose HTTP `Date` header is the wall-clock source. `None` **omits**
    /// the element — the default, because this CLI writes static files and must
    /// not bake a third-party time server into an offline artefact.
    pub utc_timing_url: Option<String>,
    /// Track-ID selection; empty = all tracks.
    pub tracks: Vec<TrackId>,
    /// Data-track identity mappings applied before the muxer.
    pub data_identity: DataIdentityMap,
    /// What the MPEG-TS demuxer does with a unit that lost packets.
    pub damaged_units: UnitLossPolicy,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            format: OutputFormat::Cmaf,
            segment_duration: DEFAULT_SEGMENT_DURATION_SECS,
            low_latency: false,
            utc_timing_url: None,
            tracks: Vec::new(),
            data_identity: DataIdentityMap::new(),
            damaged_units: UnitLossPolicy::default(),
        }
    }
}

/// Where a run's output goes as it arrives.
///
/// A run never holds its output: each chunk is handed to the sink as the mux
/// stage produces it, so a sink that writes to a file, a socket or a hasher
/// keeps the run's memory independent of the output size. A sink that collects
/// everything (a test bridge) pays that memory itself.
pub trait Emit {
    /// Append to the single binary output stream.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn append(&mut self, bytes: &[u8]) -> CliResult<()>;
    /// Write at an absolute byte offset (progressive MP4 only, and only when
    /// [`Emit::seekable`] is true).
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()>;
    /// Write a named file beside the main output (a segment or init file).
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()>;
    /// Move a file written with [`Emit::side`] to a path beside the main
    /// output (`to` may name subdirectories), for a writer that learns a
    /// file's final path only after the file was written.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()>;
    /// Write the run's text manifest.
    ///
    /// # Errors
    /// The sink's own failure, as a [`CliError`].
    fn text(&mut self, text: &str) -> CliResult<()>;
    /// Whether [`Emit::patch`] can work here; a progressive MP4 run is refused
    /// with [`CliError::ProgressiveNeedsSeekableOutput`] when it cannot.
    fn seekable(&self) -> bool;
}

/// A file [`Emit`]: the main artifact at `main_path`, side files in its parent
/// directory.
struct FileEmit {
    main_path: PathBuf,
    dir: PathBuf,
    main: Option<File>,
}

impl FileEmit {
    fn new(path: &Path) -> Self {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        Self {
            main_path: path.to_path_buf(),
            dir,
            main: None,
        }
    }

    fn ensure_dir(&self) -> CliResult<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }

    fn main(&mut self) -> CliResult<&mut File> {
        if self.main.is_none() {
            self.ensure_dir()?;
            self.main = Some(File::create(&self.main_path)?);
        }
        self.main
            .as_mut()
            .ok_or_else(|| CliError::Io(std::io::Error::other("output file not opened")))
    }
}

impl Emit for FileEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        let file = self.main()?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(bytes)?;
        Ok(())
    }

    fn patch(&mut self, offset: u64, bytes: &[u8]) -> CliResult<()> {
        let file = self.main()?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        Ok(())
    }

    fn side(&mut self, name: &str, bytes: &[u8]) -> CliResult<()> {
        self.ensure_dir()?;
        std::fs::write(self.dir.join(name), bytes)?;
        Ok(())
    }

    fn rename_side(&mut self, from: &str, to: &str) -> CliResult<()> {
        let target = self.dir.join(to);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(self.dir.join(from), target)?;
        Ok(())
    }

    fn text(&mut self, text: &str) -> CliResult<()> {
        self.ensure_dir()?;
        std::fs::write(&self.main_path, text)?;
        Ok(())
    }

    fn seekable(&self) -> bool {
        true
    }
}

/// Standard-output [`Emit`]: appends only.
struct StdoutEmit {
    out: std::io::Stdout,
}

impl StdoutEmit {
    fn new() -> Self {
        Self {
            out: std::io::stdout(),
        }
    }
}

impl Emit for StdoutEmit {
    fn append(&mut self, bytes: &[u8]) -> CliResult<()> {
        self.out.write_all(bytes)?;
        self.out.flush()?;
        Ok(())
    }

    fn patch(&mut self, _offset: u64, _bytes: &[u8]) -> CliResult<()> {
        Err(CliError::ProgressiveNeedsSeekableOutput)
    }

    fn side(&mut self, _name: &str, _bytes: &[u8]) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn rename_side(&mut self, _from: &str, _to: &str) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn text(&mut self, _text: &str) -> CliResult<()> {
        Err(CliError::ManifestToStdout)
    }

    fn seekable(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// The mux stage and its output sinks
// ---------------------------------------------------------------------------

/// One CMAF-HLS segment as its playlist needs it: the duration measured out of
/// the produced bytes, and whether the segmenter cut it after a timeline break.
struct MeasuredSegment {
    secs: f64,
    discontinuous: bool,
}

enum Kind {
    Cmaf(Box<CmafMuxStage>),
    Ts(Box<TsMuxStage>),
    Hls {
        segmenter: Segmenter,
        measured: Vec<MeasuredSegment>,
    },
    TsHls(Box<StreamingTsHlsSegmenter>),
    Dash(Box<DashStream>),
    Progressive(Box<ProgressiveMuxStage>),
    Mkv(Box<MkvMuxStage>),
    Flv(Box<FlvMuxStage>),
    Smooth(Box<SmoothStream>),
    LlHls(Box<LlHlsStream>),
}

/// The Smooth Streaming writer: [`SmoothSegmenter`] cuts each stream's
/// fragments. A fragment is written under a provisional name as it arrives and
/// moved, once the input has ended and the quality levels' bitrates are known,
/// to the path the manifest's `Url` pattern names for it
/// (`QualityLevels(<bitrate>)/Fragments(<name>=<start time>)`, MS-SSTR
/// §2.2.2.4); the manifest is rendered from the summaries at the same point.
struct SmoothStream {
    segmenter: SmoothSegmenter,
    log: SegmentSummaryLog,
    names: Vec<(TrackId, String)>,
    staged: Vec<StagedFragment>,
}

struct StagedFragment {
    track: TrackId,
    start: u64,
    staged_name: String,
}

impl SmoothStream {
    fn new(specs: &[TrackSpec], origin: TimelineOrigin, segment_duration: u32) -> CliResult<Self> {
        let names = SmoothPackager
            .stream_names(specs)?
            .into_iter()
            .zip(specs)
            .map(|(name, spec)| (spec.track_id, name))
            .collect();
        let segmenter = SmoothSegmenter::new(
            specs.to_vec(),
            SmoothOrigin::new(origin.ticks().0, origin.ticks().1),
            Duration::from_secs(u64::from(segment_duration.max(1))),
            pending_limits(),
        )?;
        Ok(Self {
            segmenter,
            log: SegmentSummaryLog::with_capacity(crate::segment_log::LogCapacity::Unbounded),
            names,
            staged: Vec::new(),
        })
    }

    fn stream_name(&self, track: TrackId) -> CliResult<&str> {
        self.names
            .iter()
            .find(|(candidate, _)| *candidate == track)
            .map(|(_, name)| name.as_str())
            .ok_or(CliError::Transmux(crate::Error::UnannouncedTrack { track }))
    }

    fn stage(&mut self, segment: &SegmentOut, emit: &mut dyn Emit) -> CliResult<()> {
        let track = segment.summary.track;
        let start = segment.summary.start;
        let staged_name = format!(
            "{}-{}.fragment",
            self.stream_name(track)?,
            segment.summary.sequence
        );
        emit.side(&staged_name, &segment.bytes)?;
        self.staged.push(StagedFragment {
            track,
            start,
            staged_name,
        });
        self.log.push(segment)?;
        Ok(())
    }

    fn place_fragments(&self, specs: &[TrackSpec], emit: &mut dyn Emit) -> CliResult<()> {
        let qualities = SmoothPackager.stream_quality_levels(specs, &self.log)?;
        for fragment in &self.staged {
            let index = specs
                .iter()
                .position(|spec| spec.track_id == fragment.track)
                .ok_or(CliError::Transmux(crate::Error::UnannouncedTrack {
                    track: fragment.track,
                }))?;
            let quality =
                qualities
                    .get(index)
                    .ok_or(CliError::Transmux(crate::Error::InvalidInput(
                        "smooth: a track has no quality level",
                    )))?;
            let path = broadcast_smooth::FragmentUrlPattern::new(self.stream_name(fragment.track)?)
                .map_err(|_| {
                    CliError::Transmux(crate::Error::InvalidInput(
                        "smooth: a stream name is not a URI-safe track name",
                    ))
                })?
                .expand(quality, fragment.start);
            emit.rename_side(&fragment.staged_name, &path)?;
        }
        Ok(())
    }
}

/// The LL-HLS writer: [`LlHlsSegmenter`] cuts parts and segments, written
/// beside the playlist as `seg<N>.<P>.m4s` and `seg<N>.m4s`; the playlist is
/// rendered once the input has ended.
struct LlHlsStream {
    segmenter: LlHlsSegmenter,
    part_target: Duration,
    open_parts: Vec<broadcast_hls::PartSpec>,
    segments: Vec<broadcast_hls::MediaSegment>,
}

/// Content keys for `--decrypt`. Without the `cenc` feature the CLI has no
/// `--decrypt` flag, so this is an uninhabited `Option` and the parameter
/// threads through unused (`CliStream::start` ignores it).
#[cfg(feature = "cenc")]
type DecryptKeys = Option<crate::cenc_decrypt::KeyMap>;
#[cfg(not(feature = "cenc"))]
type DecryptKeys = Option<core::convert::Infallible>;

struct CliStream {
    kind: Kind,
    interleave: InterleaveStage,
    /// Present when the input's earliest decode time is negative (B-frame
    /// lead-in): no output states a negative decode time, so every track
    /// shifts by the same amount and the earliest starts at zero.
    rebase: Option<RebaseStage>,
    specs: Vec<TrackSpec>,
    opts: Opts,
    origin: TimelineOrigin,
    /// Tracks that had no timed sample when the output started: each is placed
    /// at its real offset from `origin` when its first one arrives.
    unplaced: Vec<TrackId>,
    /// The `--decrypt` stage, standing between the demux events and the
    /// interleave/mux path. `None` when the caller did not ask to decrypt.
    #[cfg(feature = "cenc")]
    decrypt: Option<crate::cenc_decrypt::CencDecryptStage>,
}

impl CliStream {
    fn start(
        specs: Vec<TrackSpec>,
        movie_timescale: Timescale,
        starts: &TrackStarts,
        opts: &Opts,
        emit: &mut dyn Emit,
        plan: Option<isobmff::plan::OwnedPlan>,
        keys: DecryptKeys,
    ) -> CliResult<Self> {
        let specs = apply_identity(&specs, &opts.data_identity)?;
        #[cfg(feature = "cenc")]
        let (decrypt, specs) = match keys {
            Some(keys) => {
                let mut stage = crate::cenc_decrypt::CencDecryptStage::new(
                    keys,
                    isobmff_limits().max_need_bytes(),
                );
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                let clear = specs
                    .into_iter()
                    .map(|mut spec| {
                        spec.protection = None;
                        spec
                    })
                    .collect();
                (Some(stage), clear)
            }
            None => (None, specs),
        };
        #[cfg(not(feature = "cenc"))]
        let _ = keys;
        #[cfg(not(feature = "cenc"))]
        let specs = specs;
        let offsets = starts.offsets(&specs);
        let kind = match opts.format {
            OutputFormat::Cmaf => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let cut = match choose_anchor(specs.iter().map(|spec| &spec.config)) {
                    Ok(index) => FragmentCut::AnchorKeyframe {
                        track: specs[index].track_id,
                        target,
                    },
                    Err(_) => FragmentCut::OnFlush,
                };
                let mut stage = CmafMuxStage::new(movie_timescale, cut, 1, isobmff_limits());
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                Kind::Cmaf(Box::new(stage))
            }
            OutputFormat::Ts => {
                let mut stage = TsMuxStage::new(
                    Some(DEFAULT_PSI_INTERVAL),
                    TS_MUX_HELD_LIMIT_BYTES,
                    ts_hls_timings().max_pcr_fill,
                );
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                Kind::Ts(Box::new(stage))
            }
            OutputFormat::Hls => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let mut segmenter =
                    Segmenter::new(specs.clone(), movie_timescale, target, pending_limits())?;
                for (spec, base) in specs.iter().zip(&offsets) {
                    segmenter.set_start_decode_time(spec.track_id, *base)?;
                }
                emit.side(
                    HLS_INIT_FILE,
                    &protect_init(segmenter.init_segment()?, &specs)?,
                )?;
                Kind::Hls {
                    segmenter,
                    measured: Vec::new(),
                }
            }
            OutputFormat::TsHls => {
                let mut segmenter = StreamingTsHlsSegmenter::new(
                    specs.clone(),
                    core::time::Duration::from_secs(u64::from(opts.segment_duration)),
                    usize::MAX,
                    pending_limits(),
                    ts_hls_timings(),
                )?;
                for (spec, base) in specs.iter().zip(&offsets) {
                    segmenter.set_start_decode_time(spec.track_id, *base)?;
                }
                Kind::TsHls(Box::new(segmenter))
            }
            OutputFormat::Dash => Kind::Dash(Box::new(DashStream::new(
                specs.clone(),
                movie_timescale,
                &offsets,
                opts,
            )?)),
            OutputFormat::Mkv => {
                let mut stage = MkvMuxStage::new(MKV_CLUSTER_SPAN);
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                Kind::Mkv(Box::new(stage))
            }
            OutputFormat::Flv => {
                let mut stage = FlvMuxStage::new();
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                Kind::Flv(Box::new(stage))
            }
            OutputFormat::Smooth => Kind::Smooth(Box::new(SmoothStream::new(
                &specs,
                starts.origin(&specs),
                opts.segment_duration,
            )?)),
            OutputFormat::LlHls => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let part_target = LL_HLS_PART_TARGET.min(target);
                let mut segmenter = LlHlsSegmenter::with_part_target(
                    specs.clone(),
                    movie_timescale,
                    target,
                    part_target,
                    pending_limits(),
                )?;
                for (spec, base) in specs.iter().zip(&offsets) {
                    segmenter.set_start_decode_time(spec.track_id, *base)?;
                }
                emit.side(
                    HLS_INIT_FILE,
                    &protect_init(segmenter.init_segment()?, &specs)?,
                )?;
                Kind::LlHls(Box::new(LlHlsStream {
                    segmenter,
                    part_target,
                    open_parts: Vec::new(),
                    segments: Vec::new(),
                }))
            }
            OutputFormat::Progressive => {
                let plan = plan.ok_or(crate::Error::ProgressiveNeedsReplayableInput)?;
                let layout = isobmff::writer::Layout::new(
                    true,
                    isobmff::writer::Interleave::ByDuration {
                        millis: PROGRESSIVE_INTERLEAVE_MILLIS,
                    },
                    isobmff::writer::Sink::Seekable,
                );
                let movie = isobmff::writer::MovieHeader::new(movie_timescale);
                let mut stage = ProgressiveMuxStage::new(plan, layout, movie, isobmff_limits());
                for spec in &specs {
                    stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
                }
                Kind::Progressive(Box::new(stage))
            }
        };
        let mut interleave = InterleaveStage::new(
            interleave_limits(),
            if matches!(opts.format, OutputFormat::Hls | OutputFormat::LlHls) {
                InterleaveOrder::SortedWithinTrack
            } else {
                InterleaveOrder::Arrival
            },
        );
        for spec in &specs {
            interleave.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
        }
        while interleave.poll().is_some() {}
        let origin = starts.origin(&specs);
        let rebase =
            (origin.ticks().0 < 0 && opts.format != OutputFormat::Progressive).then(|| {
                let mut origins = RebaseOrigin::new();
                for spec in &specs {
                    origins.set(spec.track_id, origin.in_timescale(spec.timescale));
                }
                RebaseStage::with_origin(origins)
            });
        let unplaced = specs
            .iter()
            .map(|spec| spec.track_id)
            .filter(|track| starts.first(*track).is_none())
            .collect();
        Ok(Self {
            kind,
            interleave,
            rebase,
            specs,
            opts: opts.clone(),
            origin,
            unplaced,
            #[cfg(feature = "cenc")]
            decrypt,
        })
    }

    fn event(&mut self, event: DemuxEvent, emit: &mut dyn Emit) -> CliResult<()> {
        match event {
            DemuxEvent::Sample { track_id, sample } => self.sample(track_id, sample, emit),
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => self.announce(spec),
            DemuxEvent::Discontinuity { track, .. } => self.discontinuity(track, emit),
            _ => Ok(()),
        }
    }

    /// Forward a timeline break to the output stage, which states it in that
    /// output's own format: an HLS playlist's `#EXT-X-DISCONTINUITY`, a TS
    /// packet's `discontinuity_indicator`, a new CMAF fragment, a DASH Period,
    /// or a progressive file whose sample timeline continues across it. No
    /// output refuses the mark.
    ///
    /// Everything held for decode-order interleaving is released first: the
    /// break lies after every sample the demux already produced, so those must
    /// reach the stage before the mark or the segmenter would flag a cut that
    /// ends before the break.
    fn discontinuity(&mut self, track: Option<TrackId>, emit: &mut dyn Emit) -> CliResult<()> {
        #[cfg(feature = "cenc")]
        if self.decrypt.is_some() {
            self.drain_decrypt(None)?;
        }
        self.interleave
            .feed(MuxInput::Discontinuity { track }, Instant::ZERO)?;
        self.drain_order(emit)
    }

    /// Feed a track's changed `tenc` (or any other spec update) to the decrypt
    /// stage, whose held samples then become decipherable. A track the caller
    /// filtered out is dropped for the same reason [`Self::sample`] drops its
    /// samples: the muxers never see that track either.
    #[cfg(feature = "cenc")]
    fn announce(&mut self, spec: TrackSpec) -> CliResult<()> {
        let Some(stage) = self.decrypt.as_mut() else {
            return Ok(());
        };
        if !self.specs.iter().any(|kept| kept.track_id == spec.track_id) {
            return Ok(());
        }
        stage.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)?;
        self.drain_decrypt(None)
    }

    #[cfg(not(feature = "cenc"))]
    fn announce(&mut self, _spec: TrackSpec) -> CliResult<()> {
        Ok(())
    }

    /// Place a track that had no timed sample when the output started at its
    /// real offset from the origin the other tracks established, in the
    /// output's own terms. A sample that precedes the origin cannot be placed
    /// before it: the track starts at the origin and the shift is reported.
    fn place_late_track(&mut self, track: TrackId, sample: &Sample) -> CliResult<()> {
        let Some(at) = self.unplaced.iter().position(|unplaced| *unplaced == track) else {
            return Ok(());
        };
        let Some(dts) = sample.timing.and_then(|timing| timing.dts()) else {
            return Ok(());
        };
        self.unplaced.swap_remove(at);
        let Some(spec) = self.specs.iter().find(|spec| spec.track_id == track) else {
            return Ok(());
        };
        let ahead = dts.saturating_sub(self.origin.in_timescale(spec.timescale));
        let offset = u64::try_from(ahead).unwrap_or(0);
        if ahead < 0 {
            eprintln!(
                "warning: track {} first appeared {} ticks before the output's origin and starts at the origin",
                track.value(),
                ahead.unsigned_abs()
            );
        }
        match &mut self.kind {
            Kind::Hls { segmenter, .. } => segmenter.set_start_decode_time(track, offset)?,
            Kind::TsHls(segmenter) => segmenter.set_start_decode_time(track, offset)?,
            Kind::LlHls(stream) => stream.segmenter.set_start_decode_time(track, offset)?,
            Kind::Dash(stage) => stage.place_track(track, offset)?,
            _ => {}
        }
        Ok(())
    }

    fn sample(&mut self, track: TrackId, sample: Sample, emit: &mut dyn Emit) -> CliResult<()> {
        self.place_late_track(track, &sample)?;
        #[cfg(feature = "cenc")]
        if let Some(stage) = self.decrypt.as_mut() {
            if !self.specs.iter().any(|kept| kept.track_id == track) {
                return Ok(());
            }
            stage.feed(MuxInput::Sample { track, sample }, Instant::ZERO)?;
            return self.drain_decrypt(Some(emit));
        }
        self.interleave_sample(track, sample)?;
        self.drain_order(emit)
    }

    fn interleave_sample(&mut self, track: TrackId, sample: Sample) -> CliResult<()> {
        if !self.specs.iter().any(|kept| kept.track_id == track) {
            return Ok(());
        }
        self.interleave
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)?;
        Ok(())
    }

    /// Collect the decrypt stage's output and interleave the samples it
    /// released (a late `tenc` can release a whole held run at once).
    #[cfg(feature = "cenc")]
    fn drain_decrypt(&mut self, mut emit: Option<&mut dyn Emit>) -> CliResult<()> {
        loop {
            let Some(output) = self.decrypt.as_mut().and_then(|stage| stage.poll()) else {
                break;
            };
            if let MuxInput::Sample { track, sample } = output {
                self.interleave_sample(track, sample)?;
            }
        }
        match emit.as_mut() {
            Some(emit) => self.drain_order(*emit),
            None => Ok(()),
        }
    }

    fn drain_order(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        while let Some(output) = self.interleave.poll() {
            self.input(output)?;
            self.pump(emit)?;
        }
        Ok(())
    }

    /// Feed one input a caller's transform produced (see
    /// `run_seekable_with`): samples interleave by decode time exactly as a
    /// demuxer's do, and a track re-announcement reaches the mux stage only
    /// when it differs from the track set the stage was built with.
    fn transformed(&mut self, input: MuxInput, emit: &mut dyn Emit) -> CliResult<()> {
        match input {
            MuxInput::Sample { track, sample } => {
                self.interleave_sample(track, sample)?;
                self.drain_order(emit)
            }
            MuxInput::Track(spec) => {
                if self.specs.contains(&spec) {
                    return Ok(());
                }
                self.interleave.feed(MuxInput::Track(spec), Instant::ZERO)?;
                self.drain_order(emit)
            }
            other => {
                self.interleave.feed(other, Instant::ZERO)?;
                self.drain_order(emit)
            }
        }
    }

    fn input(&mut self, input: MuxInput) -> CliResult<()> {
        let Some(rebase) = self.rebase.as_mut() else {
            return self.mux_input(input);
        };
        rebase.feed(input, Instant::ZERO)?;
        let mut shifted = Vec::new();
        while let Some(output) = rebase.poll() {
            shifted.push(output);
        }
        for output in shifted {
            self.mux_input(output)?;
        }
        Ok(())
    }

    fn mux_input(&mut self, input: MuxInput) -> CliResult<()> {
        match &mut self.kind {
            Kind::Cmaf(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Ts(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Hls { segmenter, .. } => segmenter.feed(input, Instant::ZERO)?,
            Kind::TsHls(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Progressive(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Mkv(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Flv(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Smooth(stream) => stream.segmenter.feed(input, Instant::ZERO)?,
            Kind::LlHls(stream) => stream.segmenter.feed(input, Instant::ZERO)?,
            Kind::Dash(stage) => stage.feed(input)?,
        }
        Ok(())
    }

    fn pump(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        let mut outputs = Vec::new();
        match &mut self.kind {
            Kind::Cmaf(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Ts(stage) => drain_stage(&mut **stage, &mut outputs),
            Kind::Hls { segmenter, .. } => drain_stage(segmenter, &mut outputs),
            Kind::TsHls(stage) => drain_stage(&mut **stage, &mut outputs),
            Kind::Progressive(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Mkv(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Flv(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Smooth(stream) => drain_stage(&mut stream.segmenter, &mut outputs),
            Kind::LlHls(stream) => {
                while let Some(output) = stream.segmenter.poll() {
                    match output {
                        LlHlsStageOutput::Part(part) => {
                            let name =
                                format!("seg{}.{}.m4s", part.segment_seq, part.part_index.value());
                            emit.side(&name, &part.bytes)?;
                            stream.open_parts.push(
                                broadcast_hls::PartSpec::new(
                                    name,
                                    broadcast_hls::DecimalSeconds::from_duration(part.duration),
                                )
                                .with_independent(part.independent),
                            );
                        }
                        LlHlsStageOutput::Segment(segment) => {
                            let name = format!("seg{}.m4s", segment.segment_seq);
                            emit.side(&name, &segment.bytes)?;
                            stream.segments.push(broadcast_hls::MediaSegment {
                                uri: name,
                                duration: broadcast_hls::DecimalSeconds::from_duration(
                                    segment.duration,
                                ),
                                discontinuous: segment.discontinuous,
                                parts: core::mem::take(&mut stream.open_parts),
                                map: Some(broadcast_hls::MapTag {
                                    uri: String::from(HLS_INIT_FILE),
                                    byte_range: None,
                                    extra_attrs: Vec::new(),
                                }),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            Kind::Dash(stage) => {
                for (name, bytes) in stage.take_files() {
                    emit.side(&name, &bytes)?;
                }
            }
        }
        self.emit_outputs(&outputs, emit)
    }

    fn emit_outputs(&mut self, outputs: &[MuxOutput], emit: &mut dyn Emit) -> CliResult<()> {
        for output in outputs {
            match (self.opts.format, output) {
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Init(bytes)) => {
                    emit.append(&protect_init(bytes.to_vec(), &self.specs)?)?
                }
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Bytes(bytes)) => {
                    emit.append(bytes)?
                }
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Segment(segment)) => {
                    emit.append(&segment.bytes)?
                }
                (OutputFormat::Hls, MuxOutput::Segment(segment)) => {
                    let index = match &self.kind {
                        Kind::Hls { measured, .. } => measured.len(),
                        _ => 0,
                    };
                    emit.side(&format!("seg{index}.m4s"), &segment.bytes)?;
                    let secs =
                        segment.summary.duration as f64 / f64::from(segment.summary.timescale);
                    if let Kind::Hls { measured, .. } = &mut self.kind {
                        measured.push(MeasuredSegment {
                            secs,
                            discontinuous: segment.summary.discontinuous,
                        });
                    }
                }
                (OutputFormat::TsHls, MuxOutput::Segment(segment)) => {
                    emit.side(
                        &format!("seg{}.ts", segment.summary.sequence),
                        &segment.bytes,
                    )?;
                }
                (OutputFormat::Progressive, MuxOutput::Bytes(bytes)) => emit.append(bytes)?,
                (OutputFormat::Progressive, MuxOutput::BytesAt { offset, bytes }) => {
                    emit.patch(*offset, bytes)?
                }
                (OutputFormat::Mkv | OutputFormat::Flv, MuxOutput::Bytes(bytes)) => {
                    emit.append(bytes)?
                }
                (OutputFormat::Mkv | OutputFormat::Flv, MuxOutput::BytesAt { offset, bytes })
                    if emit.seekable() =>
                {
                    emit.patch(*offset, bytes)?
                }
                (OutputFormat::Smooth, MuxOutput::Segment(segment)) => {
                    if let Kind::Smooth(stream) = &mut self.kind {
                        stream.stage(segment, emit)?;
                    }
                }
                (_, MuxOutput::Text(text)) => emit.text(text)?,
                // Every CLI output states a break in-band, in its own format,
                // before its bytes are written: a TS adaptation-field
                // `discontinuity_indicator`, a new CMAF fragment whose `tfdt`
                // carries the (given or rebased) decode time, an HLS
                // `#EXT-X-DISCONTINUITY`, a new DASH Period, or a progressive
                // `stts` timeline that continues across the break. An emitted
                // marker is therefore already accounted for, and the sink has
                // no out-of-band channel to place it in.
                (_, MuxOutput::Discontinuity { .. }) => {}
                _ => {}
            }
        }
        Ok(())
    }

    fn finish(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        self.interleave.finish()?;
        self.drain_order(emit)?;
        if self.interleave.degraded_releases() > 0 {
            eprintln!(
                "warning: the interleave hold reached its limit {} time(s); samples left their tracks' decode order",
                self.interleave.degraded_releases()
            );
        }
        match &mut self.kind {
            Kind::Cmaf(stage) => stage.finish()?,
            Kind::Ts(stage) => stage.finish()?,
            Kind::Hls { segmenter, .. } => segmenter.finish()?,
            Kind::TsHls(stage) => stage.finish()?,
            Kind::Progressive(stage) => stage.finish()?,
            Kind::Mkv(stage) => stage.finish()?,
            Kind::Flv(stage) => stage.finish()?,
            Kind::Smooth(stream) => stream.segmenter.finish()?,
            Kind::LlHls(stream) => stream.segmenter.finish()?,
            Kind::Dash(stage) => stage.finish_segmenter()?,
        }
        self.pump(emit)?;
        match &mut self.kind {
            Kind::Hls { measured, .. } => {
                let text = render_cmaf_hls_playlist(measured)?;
                emit.text(&text)?;
            }
            Kind::TsHls(stage) => {
                let text = stage.playlist()?;
                emit.text(&text)?;
            }
            Kind::Smooth(stream) => {
                stream.place_fragments(&self.specs, emit)?;
                let text = SmoothPackager.render(&self.specs, &stream.log)?;
                emit.text(&text)?;
            }
            Kind::LlHls(stream) => {
                let text = render_ll_hls_playlist(&stream.segments, stream.part_target)?;
                emit.text(&text)?;
            }
            Kind::Dash(stage) => {
                stage.finish_tracks()?;
                for (name, bytes) in stage.take_files() {
                    emit.side(&name, &bytes)?;
                }
                let text = stage.render()?;
                emit.text(&text)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Drain every output a stage has queued.
fn drain_stage<S>(stage: &mut S, out: &mut Vec<MuxOutput>)
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
{
    while let Some(output) = stage.poll() {
        out.push(output);
    }
}

// ---------------------------------------------------------------------------
// DASH: one Representation per track, cut at the anchor's shared boundaries
// ---------------------------------------------------------------------------

/// One Representation's buffered samples and pending boundary instants.
struct DashTrack {
    spec: TrackSpec,
    pending: std::collections::VecDeque<Sample>,
    /// `(start, end)` boundary instants in this track's timescale.
    boundaries: std::collections::VecDeque<(u64, u64)>,
    clock: MediaClock,
    elapsed: u64,
    next_segment: u32,
    /// Where this track's first sample sits on the shared timeline, in its
    /// timescale: its first segment starts there, whatever the anchor's grid.
    base: u64,
    opened: bool,
}

/// The DASH writer: a multi-track [`Segmenter`] decides the shared segment
/// boundaries (so every Representation stays aligned), while each track's
/// samples are buffered until its own range is decided, then written as its own
/// `chunk-stream{id}-{n}.m4s` — the shape the MPD's Representations address.
struct DashStream {
    specs: Vec<TrackSpec>,
    opts: Opts,
    segmenter: Segmenter,
    anchor: usize,
    anchor_scale: u64,
    anchor_buf: std::collections::VecDeque<Sample>,
    anchor_clock: MediaClock,
    prev_end: u64,
    /// Whether the Representations state their segments on a
    /// `SegmentTimeline` ([`Self::state_starts`]).
    timeline: bool,
    tracks: Vec<DashTrack>,
    log: SegmentSummaryLog,
    files: Vec<(String, Vec<u8>)>,
    /// A break reached the writer as an out-of-band output: the next segment
    /// opens a new presentation period.
    pending_boundary: bool,
}

/// An init segment that states the protection `specs` carry (`sinf`/`tenc`),
/// so protected samples passed through are signalled in the output; a spec
/// without protection leaves its track as built.
fn protect_init(mut init: Vec<u8>, specs: &[TrackSpec]) -> crate::Result<Vec<u8>> {
    for spec in specs {
        if let Some(protection) = &spec.protection {
            init = crate::cenc_segment::protect_init_segment(
                &init,
                spec.track_id,
                protection,
                &isobmff_limits(),
            )?;
        }
        if let Some(protection) = &spec.unrecognised_protection {
            init = crate::cenc_segment::carry_unrecognised_protection(
                &init,
                spec.track_id,
                protection,
                &isobmff_limits(),
            )?;
        }
    }
    Ok(init)
}

impl DashStream {
    fn new(
        specs: Vec<TrackSpec>,
        movie_timescale: Timescale,
        offsets: &[u64],
        opts: &Opts,
    ) -> CliResult<Self> {
        let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
        let mut segmenter =
            Segmenter::new(specs.clone(), movie_timescale, target, pending_limits())?;
        for (spec, base) in specs.iter().zip(offsets) {
            segmenter.set_start_decode_time(spec.track_id, *base)?;
        }
        let anchor = choose_anchor(specs.iter().map(|spec| &spec.config))?;
        let anchor_ts = specs[anchor].timescale;
        let mut files = Vec::with_capacity(specs.len());
        for spec in &specs {
            let init = protect_init(
                build_init_segment(core::slice::from_ref(spec), movie_timescale)?,
                core::slice::from_ref(spec),
            )?;
            files.push((format!("init-stream{}.m4s", spec.track_id.value()), init));
        }
        let segment = u64::from(opts.segment_duration.max(1));
        let beyond_tolerance = specs.iter().zip(offsets).any(|(spec, base)| {
            base.saturating_mul(PERCENT)
                > DASH_DEFAULT_TOLERANCE_PERCENT
                    .saturating_mul(segment)
                    .saturating_mul(u64::from(spec.timescale.get()))
        });
        let leads_anchor = specs.iter().zip(offsets).any(|(spec, base)| {
            u128::from(*base) * u128::from(anchor_ts.get())
                < u128::from(offsets[anchor]) * u128::from(spec.timescale.get())
        });
        let timeline = beyond_tolerance || leads_anchor;
        let tracks = specs
            .iter()
            .zip(offsets)
            .map(|(spec, base)| DashTrack {
                spec: spec.clone(),
                pending: std::collections::VecDeque::new(),
                boundaries: std::collections::VecDeque::new(),
                clock: MediaClock::new(),
                elapsed: *base,
                next_segment: 0,
                base: *base,
                opened: false,
            })
            .collect();
        Ok(Self {
            specs,
            opts: opts.clone(),
            segmenter,
            anchor,
            anchor_scale: u64::from(anchor_ts.get()),
            anchor_buf: std::collections::VecDeque::new(),
            anchor_clock: MediaClock::new(),
            prev_end: offsets[anchor],
            timeline,
            tracks,
            log: SegmentSummaryLog::with_capacity(crate::segment_log::LogCapacity::Unbounded),
            files,
            pending_boundary: false,
        })
    }

    fn feed(&mut self, input: MuxInput) -> CliResult<()> {
        match input {
            MuxInput::Sample { track, sample } => {
                self.segmenter.feed(
                    MuxInput::Sample {
                        track,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )?;
                self.process_segments()?;
                if let Some(state) = self
                    .tracks
                    .iter_mut()
                    .find(|state| state.spec.track_id == track)
                {
                    state.pending.push_back(sample.clone());
                }
                if track == self.specs[self.anchor].track_id {
                    self.anchor_buf.push_back(sample);
                }
                self.drain_tracks(false)
            }
            MuxInput::Discontinuity { track } => {
                self.segmenter
                    .feed(MuxInput::Discontinuity { track }, Instant::ZERO)?;
                self.process_segments()
            }
            MuxInput::Flush => {
                self.finish_segmenter()?;
                self.finish_tracks()
            }
            MuxInput::Track(_) => Ok(()),
            MuxInput::TrackRemoved { .. } => {
                Err(crate::Error::TrackRemovalNotCarried { stage: "dash" }.into())
            }
        }
    }

    /// Put a track that had no sample when the output started at `offset`
    /// ticks after the origin, and state the Representations on a
    /// `SegmentTimeline` when that offset needs one.
    fn place_track(&mut self, track: TrackId, offset: u64) -> CliResult<()> {
        self.segmenter.set_start_decode_time(track, offset)?;
        let anchor_base = self.tracks[self.anchor].base;
        let segment = u64::from(self.opts.segment_duration.max(1));
        let anchor_scale = self.anchor_scale;
        let Some(state) = self
            .tracks
            .iter_mut()
            .find(|state| state.spec.track_id == track && !state.opened)
        else {
            return Ok(());
        };
        state.base = offset;
        state.elapsed = offset;
        let scale = u64::from(state.spec.timescale.get());
        let beyond_tolerance = offset.saturating_mul(PERCENT)
            > DASH_DEFAULT_TOLERANCE_PERCENT
                .saturating_mul(segment)
                .saturating_mul(scale);
        let leads_anchor = u128::from(offset) * u128::from(anchor_scale)
            < u128::from(anchor_base) * u128::from(scale);
        self.timeline |= beyond_tolerance || leads_anchor;
        Ok(())
    }

    fn process_segments(&mut self) -> CliResult<()> {
        while let Some(output) = self.segmenter.poll() {
            match output {
                MuxOutput::Segment(segment) => self.boundary(&segment)?,
                // A segmenter whose break is out of band (LL-DASH chunks carry
                // their own `tfdt`) names it here instead of on the summary;
                // the next segment opens the new period.
                MuxOutput::Discontinuity { .. } => self.pending_boundary = true,
                _ => {}
            }
        }
        Ok(())
    }

    /// Translate one finished multi-track segment into per-track boundaries.
    fn boundary(&mut self, segment: &SegmentOut) -> CliResult<()> {
        let anchor_id = self.specs[self.anchor].track_id;
        let count = segment
            .tracks
            .iter()
            .find(|part| part.track == anchor_id)
            .map_or(0, |part| {
                usize::try_from(part.samples).unwrap_or(usize::MAX)
            });
        let mut acc = 0u64;
        for _ in 0..count {
            let sample = self
                .anchor_buf
                .pop_front()
                .ok_or(crate::Error::InvalidInput(
                    "dash: a segment names more anchor samples than were fed",
                ))?;
            acc = acc.saturating_add(self.anchor_clock.tick(&sample));
        }
        let end = self.prev_end.saturating_add(acc);
        let broke = segment.summary.discontinuous || core::mem::take(&mut self.pending_boundary);
        for state in &mut self.tracks {
            let scale = u64::from(state.spec.timescale.get());
            let grid_start = self.prev_end.saturating_mul(scale) / self.anchor_scale;
            let end_ticks = end.saturating_mul(scale) / self.anchor_scale;
            let start = grid_start;
            if broke {
                self.log.push_boundary(PeriodBoundary {
                    sequence: segment.summary.sequence,
                    track: state.spec.track_id,
                    start,
                    timescale: state.spec.timescale.get(),
                });
            }
            state.boundaries.push_back((start, end_ticks));
        }
        self.prev_end = end;
        Ok(())
    }

    fn drain_tracks(&mut self, final_input: bool) -> CliResult<()> {
        let timeline = self.timeline;
        let mut produced = Vec::new();
        for index in 0..self.tracks.len() {
            let mut parts = Vec::new();
            {
                let state = &mut self.tracks[index];
                while let Some(&(grid_start, end)) = state.boundaries.front() {
                    let last = final_input && state.boundaries.len() == 1;
                    if self.timeline && !state.opened && end <= state.base && !last {
                        state.boundaries.pop_front();
                        continue;
                    }
                    let decode_time = state.elapsed;
                    let Some(count) = plan_consume(state, end, last, final_input) else {
                        break;
                    };
                    if count == 0 {
                        state.boundaries.pop_front();
                        continue;
                    }
                    let samples: Vec<Sample> = state.pending.drain(0..count).collect();
                    let sequence = state.next_segment.saturating_add(1);
                    let bytes = build_media_segment(
                        sequence,
                        &[FragmentTrackData::new(
                            state.spec.track_id,
                            decode_time,
                            &samples,
                        )],
                    )?;
                    let actual = segment_ticks(&bytes)?.max(presentation_ticks(&samples)?);
                    let (start, duration) = match (timeline, last) {
                        (true, true) => (decode_time, actual),
                        (true, false) => (
                            decode_time,
                            state.elapsed.saturating_sub(decode_time).max(1),
                        ),
                        (false, true) => (
                            grid_start,
                            decode_time
                                .saturating_add(actual)
                                .saturating_sub(grid_start),
                        ),
                        (false, false) => (grid_start, end.saturating_sub(grid_start).max(1)),
                    };
                    let part = TrackPart {
                        track: state.spec.track_id,
                        start,
                        duration,
                        timescale: state.spec.timescale.get(),
                        bytes: bytes.len() as u64,
                        samples: u32::try_from(samples.len()).unwrap_or(u32::MAX),
                    };
                    let name =
                        format!("chunk-stream{}-{sequence}.m4s", state.spec.track_id.value());
                    parts.push((
                        part,
                        samples.first().is_some_and(|sample| sample.flags.is_sync),
                        name,
                        bytes,
                    ));
                    state.next_segment = sequence;
                    state.opened = true;
                    state.boundaries.pop_front();
                }
            }
            for (part, independent, name, bytes) in parts {
                self.log.push_part(&part, independent)?;
                produced.push((name, bytes));
            }
        }
        self.files.extend(produced);
        Ok(())
    }

    fn finish_segmenter(&mut self) -> CliResult<()> {
        self.segmenter.finish()?;
        self.process_segments()
    }

    fn finish_tracks(&mut self) -> CliResult<()> {
        self.drain_tracks(true)
    }

    fn take_files(&mut self) -> Vec<(String, Vec<u8>)> {
        core::mem::take(&mut self.files)
    }

    fn render(&self) -> CliResult<String> {
        if self.opts.low_latency {
            let segment = Duration::from_secs(u64::from(self.opts.segment_duration.max(1)));
            let mut packager = crate::ll_dash::LlDashPackager::new(
                segment,
                segment / LL_DASH_CHUNKS_PER_SEGMENT,
                LL_DASH_LATENCY_TARGET,
                DASH_MIN_BUFFER_TIME,
                availability_start_time_now(),
            )?;
            packager.base.dynamic = false;
            packager.base.availability_start_time = None;
            self.state_starts(&mut packager.base);
            if let Some(url) = &self.opts.utc_timing_url {
                packager =
                    packager.with_utc_timing(crate::ll_dash::UTCTIMING_HTTP_HEAD_2014, url.clone());
            }
            Ok(packager.render(&self.specs, &self.log)?)
        } else {
            if self.opts.utc_timing_url.is_some() {
                return Err(CliError::UtcTimingNeedsLl);
            }
            let mut packager = DashPackager::new(DASH_MIN_BUFFER_TIME);
            self.state_starts(&mut packager);
            Ok(packager.render(&self.specs, &self.log)?)
        }
    }

    /// A `$Number$` template with one `@duration` places segment `n` at
    /// `(n - startNumber) * @duration` on the Period's timeline, and may be off
    /// by `@tolerance` percent (default 50) of `@duration` (ISO/IEC
    /// 23009-1:2026 §7,
    /// `private/specs-verified/dash/23009-1-2026/07-combined-semantics.md`); a
    /// track that starts later than that is not stated truthfully, so the
    /// Representations state their segments on a `SegmentTimeline` (§5.3.9.6),
    /// whose `S@t` is exact, still addressed by number.
    fn state_starts(&self, packager: &mut DashPackager) {
        if !self.timeline {
            return;
        }
        packager.addressing = crate::dash::Addressing::Timeline;
        packager.media_template_time = packager.media_template.clone();
        packager.segments = self
            .specs
            .iter()
            .filter_map(|spec| {
                self.log
                    .track(spec.track_id)
                    .map(|summary| crate::dash::TrackSegments {
                        track_id: spec.track_id,
                        durations: summary.segment_durations().collect(),
                    })
            })
            .collect();
    }
}

/// Consume the samples a boundary rule takes for one Representation, or `None`
/// while the track has not delivered enough samples to decide.
fn plan_consume(state: &mut DashTrack, end: u64, last: bool, final_input: bool) -> Option<usize> {
    let mut probe = state.clock;
    let mut elapsed = state.elapsed;
    let mut count = 0usize;
    while count < state.pending.len() && elapsed < end {
        elapsed = elapsed.saturating_add(probe.tick(&state.pending[count]));
        count += 1;
    }
    if final_input && last {
        count = state.pending.len();
    } else {
        if !final_input && elapsed < end {
            return None;
        }
        if count == 0 {
            if let Some(sample) = state.pending.front() {
                elapsed = elapsed.saturating_add(probe.tick(sample));
                count = 1;
            } else if !final_input {
                return None;
            }
        }
    }
    state.clock = probe;
    state.elapsed = elapsed;
    Some(count)
}

// ---------------------------------------------------------------------------
// Input probing and the demux drivers
// ---------------------------------------------------------------------------

/// The movie timescale used when a container declares none.
const DEFAULT_MOVIE_TIMESCALE_TS: Timescale = broadcast_core::timescale!(DEFAULT_MOVIE_TIMESCALE);
/// Bytes read from an input to answer one container probe step.
const PROBE_STEP_BYTES: usize = 4096;

/// `SegmentTemplate@tolerance` when absent: the percentage of `@duration` a
/// segment's MPD start time may differ from its presentation time (ISO/IEC
/// 23009-1:2026 Table 19).
const DASH_DEFAULT_TOLERANCE_PERCENT: u64 = 50;
const PERCENT: u64 = 100;

/// The CLI's read window for a forward-only MP4 (standard input): samples are
/// emitted once their batch spans 1 MiB.
const CLI_MP4_READ_WINDOW: usize = 1 << 20;

/// The CLI's bound on Matroska Blocks held behind an earlier track that has
/// not been announced: 64 MiB.
const CLI_MATROSKA_MAX_HELD_BYTES: usize = 64 << 20;

/// Probe `reader`'s leading bytes until the container is decided, returning the
/// bytes consumed (they are replayed when the input cannot seek).
fn probe_reader<R: Read>(reader: &mut R) -> CliResult<(Container, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; PROBE_STEP_BYTES];
    loop {
        match container_probe::probe_with_budget(&buf, container_probe::DEFAULT_BUDGET) {
            container_probe::Probe::Identified { format, .. } => {
                return Ok((container_from_format(format)?, buf));
            }
            container_probe::Probe::Ambiguous { .. } | container_probe::Probe::Unknown => {
                return Err(CliError::UnknownContainer);
            }
            container_probe::Probe::Insufficient { need_at_least, .. } => {
                if buf.len() >= container_probe::DEFAULT_BUDGET {
                    return Err(CliError::UnknownContainer);
                }
                let target = need_at_least
                    .max(buf.len() + 1)
                    .min(container_probe::DEFAULT_BUDGET);
                let mut want = target - buf.len();
                while want > 0 {
                    let step = want.min(chunk.len());
                    let read = reader.read(&mut chunk[..step])?;
                    if read == 0 {
                        return Err(CliError::UnknownContainer);
                    }
                    buf.extend_from_slice(&chunk[..read]);
                    want -= read;
                }
            }
            _ => return Err(CliError::UnknownContainer),
        }
    }
}

/// A reader that yields an already-consumed probe prefix first.
struct PrefixReader<R> {
    prefix: Vec<u8>,
    pos: usize,
    inner: R,
}

impl<R: Read> Read for PrefixReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos < self.prefix.len() {
            let available = self.prefix.len() - self.pos;
            let take = available.min(buf.len());
            buf[..take].copy_from_slice(&self.prefix[self.pos..self.pos + take]);
            self.pos += take;
            return Ok(take);
        }
        self.inner.read(buf)
    }
}

/// Restart a seekable input at its beginning.
fn rewind<R: Seek>(reader: &mut R) -> CliResult<()> {
    reader.seek(SeekFrom::Start(0))?;
    Ok(())
}

/// Read `want` bytes at absolute `offset`.
fn read_at<R: Read + Seek>(reader: &mut R, offset: u64, want: usize) -> CliResult<bytes::Bytes> {
    reader.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    isobmff::driver::read_up_to(reader, &mut buf, want)?;
    Ok(bytes::Bytes::from(buf))
}

/// The event sink a demux driver calls as it produces events.
type EventSink<'a> = dyn FnMut(DemuxEvent, Option<Timescale>) -> CliResult<()> + 'a;

/// Demux a seekable input to EOF, calling `sink` for each event.
fn drive_seekable<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    damaged_units: UnitLossPolicy,
    sink: &mut EventSink<'_>,
) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    match container {
        Container::MpegTs => {
            let mut demux =
                StreamingTsDemux::new(ts_demux_limits().with_damaged_units(damaged_units));
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(&buf[..read])?;
                while let Some(event) = demux.poll_event() {
                    sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
                }
            }
            demux.finish()?;
            while let Some(event) = demux.poll_event() {
                sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
            }
            Ok(())
        }
        Container::Flv => {
            let mut demux = StreamingFlvDemux::new(flv_limits());
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux
                    .feed(&buf[..read])
                    .map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
                while let Some(event) = demux.poll_event() {
                    sink(event, Some(crate::flv::FLV_TIMESCALE))?;
                }
            }
            let finished = demux.finish();
            while let Some(event) = demux.poll_event() {
                sink(event, Some(crate::flv::FLV_TIMESCALE))?;
            }
            finished.map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
            Ok(())
        }
        Container::Mp4 => {
            let mut demux =
                Mp4Demux::seekable(Mp4DemuxConfig::new(isobmff_limits()).with_total_len(total_len));
            crate::mp4_demux::drive_read_seek::<_, CliError>(
                &mut demux,
                reader,
                |demux, event| sink(event, demux.movie_timescale()),
            )??;
            Ok(())
        }
        Container::MpegPs => {
            let mut demux = StreamingPsDemux::new(ps_demux_limits());
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(&buf[..read], Instant::ZERO)?;
                while let Some(event) = demux.poll() {
                    sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
                }
            }
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
            }
            Ok(())
        }
        Container::WebM => {
            let mut demux = MatroskaDemux::seekable(
                MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_limits(matroska_limits())
                    .with_max_held_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_max_unspaced_hold_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_total_len(total_len),
            );
            loop {
                while let Some(event) = demux.poll() {
                    sink(event, Some(IR_TIMESCALE))?;
                }
                let demand = demux.demand();
                let Demand::At { offset, len } = demand else {
                    break;
                };
                let read = read_at(reader, offset, len)?;
                demux.feed(
                    MatroskaInput::At {
                        offset,
                        bytes: read,
                    },
                    Instant::ZERO,
                )?;
            }
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(IR_TIMESCALE))?;
            }
            Ok(())
        }
    }
}

/// Demux a forward-only input to EOF, calling `sink` for each event.
fn drive_forward<R: Read>(
    reader: &mut R,
    container: Container,
    damaged_units: UnitLossPolicy,
    sink: &mut EventSink<'_>,
) -> CliResult<()> {
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    match container {
        Container::MpegTs => {
            let mut demux =
                StreamingTsDemux::new(ts_demux_limits().with_damaged_units(damaged_units));
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(&buf[..read])?;
                while let Some(event) = demux.poll_event() {
                    sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
                }
            }
            demux.finish()?;
            while let Some(event) = demux.poll_event() {
                sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
            }
            Ok(())
        }
        Container::Flv => {
            let mut demux = StreamingFlvDemux::new(flv_limits());
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux
                    .feed(&buf[..read])
                    .map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
                while let Some(event) = demux.poll_event() {
                    sink(event, Some(crate::flv::FLV_TIMESCALE))?;
                }
            }
            let finished = demux.finish();
            while let Some(event) = demux.poll_event() {
                sink(event, Some(crate::flv::FLV_TIMESCALE))?;
            }
            finished.map_err(|error| crate::Error::InvalidInput(flv_reason(error)))?;
            Ok(())
        }
        Container::Mp4 => {
            let mut demux = Mp4Demux::sequential(
                Mp4DemuxConfig::new(isobmff_limits())
                    .with_read_window(core::num::NonZeroUsize::new(CLI_MP4_READ_WINDOW)),
            );
            let mut declared = false;
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(Mp4Input::Next(&buf[..read]), Instant::ZERO)?;
                if !declared {
                    let specs: Vec<TrackSpec> = demux.init_tracks().cloned().collect();
                    declared = !specs.is_empty();
                    for spec in specs {
                        sink(DemuxEvent::TrackAdded(spec), demux.movie_timescale())?;
                    }
                }
                while let Some(event) = demux.poll() {
                    sink(event, demux.movie_timescale())?;
                }
            }
            demux.feed(Mp4Input::Eof, Instant::ZERO)?;
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, demux.movie_timescale())?;
            }
            Ok(())
        }
        Container::MpegPs => {
            let mut demux = StreamingPsDemux::new(ps_demux_limits());
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(&buf[..read], Instant::ZERO)?;
                while let Some(event) = demux.poll() {
                    sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
                }
            }
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(crate::rtp::VIDEO_CLOCK_TIMESCALE))?;
            }
            Ok(())
        }
        Container::WebM => {
            let mut demux = MatroskaDemux::sequential(
                MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_limits(matroska_limits())
                    .with_max_held_bytes(CLI_MATROSKA_MAX_HELD_BYTES)
                    .with_max_unspaced_hold_bytes(CLI_MATROSKA_MAX_HELD_BYTES),
            );
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                demux.feed(MatroskaInput::Next(&buf[..read]), Instant::ZERO)?;
                while let Some(event) = demux.poll() {
                    sink(event, Some(IR_TIMESCALE))?;
                }
            }
            demux.feed(MatroskaInput::Eof, Instant::ZERO)?;
            demux.finish()?;
            while let Some(event) = demux.poll() {
                sink(event, Some(IR_TIMESCALE))?;
            }
            Ok(())
        }
    }
}

/// Map an FLV demux failure to a stable static reason (the library `Error`
/// variant takes `&'static str`).
fn flv_reason(_error: crate::flv::FlvError) -> &'static str {
    "FLV demux failed"
}

/// Collect the track set and movie timescale a demux announces.
#[derive(Default)]
struct SpecCollector {
    specs: Vec<TrackSpec>,
    movie: Option<Timescale>,
    starts: TrackStarts,
}

/// Where each track's first sample sits on the one timeline the tracks of a
/// programme share: the first decode time of each track, in its own timescale.
/// The earliest of them is the timeline's origin, and every other track starts
/// after it by the gap it had in the input (ISO/IEC 14496-12:2026 §8.8.12: a
/// fragment states its track's start as `baseMediaDecodeTime`).
#[derive(Debug, Clone, Default)]
struct TrackStarts {
    first_dts: Vec<(TrackId, i64)>,
}

impl TrackStarts {
    fn note(&mut self, track: TrackId, sample: &Sample) {
        if self.first_dts.iter().any(|(seen, _)| *seen == track) {
            return;
        }
        if let Some(dts) = sample.timing.and_then(|timing| timing.dts()) {
            self.first_dts.push((track, dts));
        }
    }

    /// Whether every one of `specs` has given its first timed sample.
    fn covers(&self, specs: &[TrackSpec]) -> bool {
        specs.iter().all(|spec| self.first(spec.track_id).is_some())
    }

    fn first(&self, track: TrackId) -> Option<i64> {
        self.first_dts
            .iter()
            .find(|(seen, _)| *seen == track)
            .map(|(_, dts)| *dts)
    }

    /// The origin of `specs`: the earliest first decode time among them.
    fn origin(&self, specs: &[TrackSpec]) -> TimelineOrigin {
        TimelineOrigin::from_first_decode_times(
            specs
                .iter()
                .map(|spec| (self.first(spec.track_id), spec.timescale)),
        )
    }

    /// How long after the origin each of `specs` starts, in its own timescale
    /// ticks, in `specs` order; a track with no timed sample starts at the
    /// origin.
    fn offsets(&self, specs: &[TrackSpec]) -> Vec<u64> {
        let origin = self.origin(specs);
        specs
            .iter()
            .map(|spec| {
                self.first(spec.track_id).map_or(0, |first| {
                    u64::try_from(first.saturating_sub(origin.in_timescale(spec.timescale)))
                        .unwrap_or(0)
                })
            })
            .collect()
    }
}

impl SpecCollector {
    fn movie(&mut self, movie: Option<Timescale>) {
        if self.movie.is_none() {
            self.movie = movie;
        }
    }

    fn event(&mut self, event: &DemuxEvent) {
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                if let Some(existing) = self
                    .specs
                    .iter_mut()
                    .find(|existing| existing.track_id == spec.track_id)
                {
                    *existing = spec.clone();
                } else {
                    self.specs.push(spec.clone());
                }
            }
            DemuxEvent::Sample { track_id, sample } => self.starts.note(*track_id, sample),
            _ => {}
        }
    }
}

/// The movie timescale a container's muxers build their `moov` with.
fn movie_timescale(container: Container, declared: Option<Timescale>) -> Timescale {
    match container {
        Container::Mp4 => declared.unwrap_or(DEFAULT_MOVIE_TIMESCALE_TS),
        Container::MpegTs => crate::rtp::VIDEO_CLOCK_TIMESCALE,
        Container::Flv => crate::flv::FLV_TIMESCALE,
        Container::MpegPs => crate::rtp::VIDEO_CLOCK_TIMESCALE,
        Container::WebM => DEFAULT_MOVIE_TIMESCALE_TS,
    }
}

/// `true` when the format writes ISOBMFF, so opaque `Data`/`Subtitle` tracks
/// that the builder cannot place must be dropped first.
fn is_bmff_format(format: OutputFormat) -> bool {
    matches!(
        format,
        OutputFormat::Cmaf
            | OutputFormat::Hls
            | OutputFormat::LlHls
            | OutputFormat::Dash
            | OutputFormat::Smooth
            | OutputFormat::Progressive
    )
}

/// Apply `--tracks` and the ISOBMFF track filter to an announced track set.
fn apply_specs(
    specs: Vec<TrackSpec>,
    opts: &Opts,
    format: OutputFormat,
) -> CliResult<Vec<TrackSpec>> {
    let mut specs = specs;
    if !opts.tracks.is_empty() {
        specs.retain(|spec| opts.tracks.contains(&spec.track_id));
        if specs.is_empty() {
            return Err(CliError::NoTracksSelected);
        }
    }
    let carries_data_identity = is_bmff_format(format) || matches!(format, OutputFormat::Mkv);
    if carries_data_identity || format == OutputFormat::Flv {
        let keeps = |spec: &TrackSpec| -> bool {
            match &spec.config {
                // A data track crosses into another container family only
                // when the caller maps it to that family's identity; its own
                // identity may be another container's (the long-standing
                // "drop opaque data from CMAF" behaviour). FLV has no data
                // carriage at all.
                CodecConfig::Data { .. } => match opts.data_identity.get(spec.track_id) {
                    Some(DataIdentity::Mp4 { .. }) => is_bmff_format(format),
                    Some(DataIdentity::Matroska { .. }) => format == OutputFormat::Mkv,
                    _ => false,
                },
                _ => !is_bmff_format(format) || spec.config.is_muxable_in_bmff(),
            }
        };
        let dropped: Vec<TrackId> = specs
            .iter()
            .filter(|spec| !keeps(spec))
            .map(|spec| spec.track_id)
            .collect();
        if !dropped.is_empty() {
            eprintln!(
                "warning: dropping track(s) {dropped:?} from {format} output \
                 (no carriage in this crate for their codec; map one with \
                 --data-identity <track>=mp4:<handler>:<sample-entry-hex> or \
                 matroska:<codec_id>[:<codec-private-hex>])"
            );
            specs.retain(keeps);
            if specs.is_empty() {
                return Err(crate::Error::InvalidInput("track filter kept no track").into());
            }
        }
    }
    if format == OutputFormat::Flv {
        let mut seen_audio = false;
        let mut seen_video = false;
        let extra: Vec<TrackId> = specs
            .iter()
            .filter(|spec| {
                let seen = if spec.config.is_audio() {
                    &mut seen_audio
                } else if spec.config.is_video() {
                    &mut seen_video
                } else {
                    return false;
                };
                core::mem::replace(seen, true)
            })
            .map(|spec| spec.track_id)
            .collect();
        if !extra.is_empty() {
            eprintln!(
                "warning: dropping track(s) {extra:?} from {format} output \
                 (an FLV stream carries one audio and one video track; select others with --tracks)"
            );
            specs.retain(|spec| !extra.contains(&spec.track_id));
        }
    }
    Ok(specs)
}

/// Apply the caller's [`DataIdentityMap`] to every announcement through the
/// one [`DataIdentityStage`], returning the track specs the muxer must use.
fn apply_identity(specs: &[TrackSpec], map: &DataIdentityMap) -> CliResult<Vec<TrackSpec>> {
    if map.is_empty() {
        return Ok(specs.to_vec());
    }
    let mut stage = DataIdentityStage::new(map.clone());
    let mut out = Vec::with_capacity(specs.len());
    for spec in specs {
        stage.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
        match stage.poll() {
            Some(MuxInput::Track(spec)) => out.push(*spec),
            _ => {
                return Err(crate::Error::InvalidInput(
                    "data identity stage produced no track announcement",
                )
                .into());
            }
        }
    }
    Ok(out)
}

/// Parse a `--data-identity <track>=<spec>` argument.
fn parse_data_identity_argument(argument: &str) -> CliResult<(TrackId, DataIdentity)> {
    let bad = || CliError::BadDataIdentity(argument.to_string());
    let (track_text, rest) = argument.split_once('=').ok_or_else(bad)?;
    let track: u32 = track_text.trim().parse().map_err(|_| bad())?;
    let identity = parse_data_identity(rest).ok_or_else(bad)?;
    Ok((TrackId::new(track), identity))
}

/// Parse the `<spec>` half of a `--data-identity` argument.
fn parse_data_identity(spec: &str) -> Option<DataIdentity> {
    let (family, tail) = spec.split_once(':')?;
    match family {
        "ts" => {
            let (stream_type, descriptors) = match tail.split_once(':') {
                Some((stream_type, hex)) => (
                    stream_type.parse::<u8>().ok()?,
                    broadcast_common::hex::hex_decode(hex)?,
                ),
                None => (tail.parse::<u8>().ok()?, Vec::new()),
            };
            Some(DataIdentity::Ts {
                stream_type,
                descriptors,
                carriage: DataCarriage::Pes,
            })
        }
        "mp4" => {
            let (handler_text, entry_hex) = tail.split_once(':')?;
            let handler_bytes = handler_text.as_bytes();
            if handler_bytes.len() != isobmff::box_types::BOX_TYPE_SIZE {
                return None;
            }
            let mut handler = [0u8; isobmff::box_types::BOX_TYPE_SIZE];
            handler.copy_from_slice(handler_bytes);
            let sample_entry = hex_bytes(entry_hex)?;
            if sample_entry.is_empty() {
                return None;
            }
            Some(DataIdentity::Mp4 {
                handler,
                sample_entry,
            })
        }
        "matroska" => {
            let (codec_id, codec_private) = match tail.split_once(':') {
                Some((codec_id, hex)) => (codec_id, hex_bytes(hex)?),
                None => (tail, bytes::Bytes::new()),
            };
            if codec_id.is_empty() {
                return None;
            }
            Some(DataIdentity::Matroska {
                codec_id: codec_id.to_string(),
                codec_private,
            })
        }
        _ => None,
    }
}

/// Decode a hex string's bytes, or `None` when it is not hex.
fn hex_bytes(text: &str) -> Option<bytes::Bytes> {
    broadcast_common::hex::hex_decode(text).map(bytes::Bytes::from)
}

// ---------------------------------------------------------------------------
// The run drivers
// ---------------------------------------------------------------------------

/// A demux-to-mux stage chain over one run: the caller's transform, the
/// mux stage built from the transform's track set, and the decode-order
/// interleave between them.
struct Transformed<T> {
    chain: MuxChain<T>,
    stream: Option<CliStream>,
    movie: Timescale,
}

impl<T> Transformed<T>
where
    T: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = crate::Error>,
{
    /// Chain `transform`, expecting `specs` — the tracks `opts` keeps.
    fn new(
        transform: T,
        specs: &[TrackSpec],
        movie: Timescale,
        hold_limit: u64,
    ) -> CliResult<Self> {
        let mut chain = MuxChain::new(
            transform,
            specs.iter().map(|spec| spec.track_id),
            hold_limit,
        );
        for spec in specs {
            chain.feed(MuxInput::Track(Box::new(spec.clone())))?;
        }
        Ok(Self {
            chain,
            stream: None,
            movie,
        })
    }

    /// Feed one demux event through the transform and release what it allows.
    fn event(&mut self, event: DemuxEvent, opts: &Opts, emit: &mut dyn Emit) -> CliResult<()> {
        if let Some(input) = MuxInput::from_demux(event) {
            self.chain.feed(input)?;
        }
        self.drain(opts, emit)
    }

    /// Build the mux stage once the track set has settled, then feed it the
    /// transform's output in order.
    fn drain(&mut self, opts: &Opts, emit: &mut dyn Emit) -> CliResult<()> {
        if self.stream.is_none() && self.chain.is_open() {
            self.stream = Some(CliStream::start(
                self.chain.specs(),
                self.movie,
                &TrackStarts::default(),
                opts,
                emit,
                None,
                no_keys(),
            )?);
        }
        let Some(stream) = self.stream.as_mut() else {
            return Ok(());
        };
        while let Some(input) = self.chain.poll() {
            stream.transformed(input, emit)?;
        }
        Ok(())
    }

    /// Flush the transform, release its tail, and finish the mux stage.
    fn finish(&mut self, opts: &Opts, emit: &mut dyn Emit) -> CliResult<()> {
        self.chain.finish()?;
        self.drain(opts, emit)?;
        match self.stream.as_mut() {
            Some(stream) => stream.finish(emit),
            None => Err(CliError::NoTracksSelected),
        }
    }
}

/// Run over a seekable input.
fn run_seekable_keyed<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    opts: &Opts,
    emit: &mut dyn Emit,
    keys: DecryptKeys,
) -> CliResult<()> {
    #[cfg(feature = "cenc")]
    if container == Container::WebM && keys.is_some() {
        return Err(crate::Error::InvalidInput(
            "--decrypt only applies to CENC-protected MP4/CMAF input",
        )
        .into());
    }
    if opts.format == OutputFormat::Progressive {
        if !emit.seekable() {
            return Err(CliError::ProgressiveNeedsSeekableOutput);
        }
        return run_progressive(reader, container, total_len, opts, emit, keys);
    }
    let (specs, movie, starts) = discover_seekable(reader, container, total_len, opts)?;
    rewind(reader)?;
    let mut stream = CliStream::start(specs, movie, &starts, opts, emit, None, keys)?;
    drive_seekable(
        reader,
        container,
        total_len,
        opts.damaged_units,
        &mut |event, _| stream.event(event, emit),
    )?;
    stream.finish(emit)
}

/// Stream a seekable input through the hub into `emit`, holding no whole
/// input and no whole output.
///
/// `total_len` is the input's length when the caller knows it. `container` is
/// what [`detect_container`] reported for the input's first bytes. A
/// progressive output replays the input, so it needs a seekable `reader` and a
/// seekable `emit`.
///
/// # Errors
/// A [`CliError`] for an unusable input or output, a refused combination, or
/// the sink's own failure.
pub fn run_seekable<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    opts: &Opts,
    emit: &mut dyn Emit,
) -> CliResult<()> {
    run_seekable_keyed(reader, container, total_len, opts, emit, no_keys())
}

/// Stream a forward-only input through the hub into `emit`.
///
/// A progressive output needs a replayable input and is refused with
/// [`crate::Error::ProgressiveNeedsReplayableInput`].
///
/// # Errors
/// As [`run_seekable`].
pub fn run_forward<R: Read>(
    reader: &mut R,
    container: Container,
    opts: &Opts,
    emit: &mut dyn Emit,
) -> CliResult<()> {
    run_forward_keyed(reader, container, opts, emit, no_keys())
}

/// [`run_seekable`] with the caller's transform between the demuxer and the
/// mux stage.
///
/// The caller supplies the stage; this assembly supplies the seam. The
/// transform is fed every demux event for the tracks `opts` keeps, and its
/// output is held until it has re-announced each of them, so the muxer's init
/// segment, PMT or media playlist describes the transform's tracks rather than
/// the source's. A track the caller dropped with [`Opts::tracks`] never reaches
/// the transform. `hold_limit` is the most the chain holds before the
/// transform has re-announced its tracks (see [`MuxChain::new`]).
///
/// A progressive output replays the input twice against a recorded sample
/// plan, so it cannot take a transform. A transform owns its timeline: the
/// tracks it emits start where it puts them, not at the offsets the input had.
///
/// # Errors
/// [`CliError::TransformNeedsReplayableInput`] for a progressive output;
/// otherwise as [`run_seekable`], plus the transform's own errors and
/// [`crate::Error::TransformHoldExceeded`].
pub fn run_seekable_with<R: Read + Seek, T>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    opts: &Opts,
    emit: &mut dyn Emit,
    transform: T,
    hold_limit: u64,
) -> CliResult<()>
where
    T: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = crate::Error>,
{
    if opts.format == OutputFormat::Progressive {
        return Err(CliError::TransformNeedsReplayableInput);
    }
    let (specs, movie, _) = discover_seekable(reader, container, total_len, opts)?;
    rewind(reader)?;
    let mut transformed = Transformed::new(transform, &specs, movie, hold_limit)?;
    drive_seekable(
        reader,
        container,
        total_len,
        opts.damaged_units,
        &mut |event, _| transformed.event(event, opts, emit),
    )?;
    transformed.finish(opts, emit)
}

fn run_forward_keyed<R: Read>(
    reader: &mut R,
    container: Container,
    opts: &Opts,
    emit: &mut dyn Emit,
    keys: DecryptKeys,
) -> CliResult<()> {
    if opts.format == OutputFormat::Progressive {
        return Err(crate::Error::ProgressiveNeedsReplayableInput.into());
    }
    let mut collector = SpecCollector::default();
    let mut pending: Vec<DemuxEvent> = Vec::new();
    let mut pending_bytes = 0u64;
    let mut resolved = false;
    let mut stream: Option<CliStream> = None;
    let mut keys = keys;
    drive_forward(
        reader,
        container,
        opts.damaged_units,
        &mut |event, movie| {
            collector.movie(movie);
            if let Some(stream) = stream.as_mut() {
                if let DemuxEvent::TrackAdded(spec) = &event
                    && !collector
                        .specs
                        .iter()
                        .any(|seen| seen.track_id == spec.track_id)
                {
                    eprintln!(
                        "warning: track {} first appeared after the output began and is dropped",
                        spec.track_id.value()
                    );
                }
                return stream.event(event, emit);
            }
            collector.event(&event);
            if let DemuxEvent::Sample { sample, .. } = &event {
                pending_bytes = pending_bytes.saturating_add(sample.data.len() as u64);
            }
            resolved |= matches!(event, DemuxEvent::TracksResolved { .. });
            let settled = pending_bytes >= FLV_TRACK_SETTLE_BYTES;
            let trigger = match container {
                Container::Flv | Container::MpegPs => settled,
                _ => settled || (resolved && collector.starts.covers(&collector.specs)),
            };
            pending.push(event);
            if trigger {
                let specs = apply_specs(collector.specs.clone(), opts, opts.format)?;
                let movie = movie_timescale(container, collector.movie);
                let mut started = CliStream::start(
                    specs,
                    movie,
                    &collector.starts,
                    opts,
                    emit,
                    None,
                    keys.take(),
                )?;
                for event in pending.drain(..) {
                    if !is_track_event(&event) {
                        started.event(event, emit)?;
                    }
                }
                stream = Some(started);
            }
            Ok(())
        },
    )?;
    match stream {
        Some(mut stream) => stream.finish(emit),
        None => {
            let specs = apply_specs(collector.specs.clone(), opts, opts.format)?;
            let movie = movie_timescale(container, collector.movie);
            let mut started = CliStream::start(
                specs,
                movie,
                &collector.starts,
                opts,
                emit,
                None,
                keys.take(),
            )?;
            for event in pending {
                if !is_track_event(&event) {
                    started.event(event, emit)?;
                }
            }
            started.finish(emit)
        }
    }
}

fn is_track_event(event: &DemuxEvent) -> bool {
    matches!(
        event,
        DemuxEvent::TrackAdded(_) | DemuxEvent::TrackUpdated(_)
    )
}

/// Read the announced track set, the movie timescale and where each track
/// starts from a seekable input.
fn discover_seekable<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    opts: &Opts,
) -> CliResult<(Vec<TrackSpec>, Timescale, TrackStarts)> {
    let mut collector = SpecCollector::default();
    drive_seekable(
        reader,
        container,
        total_len,
        opts.damaged_units,
        &mut |event, movie| {
            collector.movie(movie);
            collector.event(&event);
            Ok(())
        },
    )?;
    let specs = apply_specs(collector.specs.clone(), opts, opts.format)?;
    let movie = movie_timescale(container, collector.movie);
    Ok((specs, movie, collector.starts))
}

/// Three passes over a seekable input: the track set (a demuxer may announce a
/// track after the first samples of another, and the plan and the file header
/// both need the whole set before their first sample), a descriptor-only plan
/// pass, then the progressive writer at the offsets that plan fixed.
fn run_progressive<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    opts: &Opts,
    emit: &mut dyn Emit,
    keys: DecryptKeys,
) -> CliResult<()> {
    let (specs, movie, starts) = discover_seekable(reader, container, total_len, opts)?;
    rewind(reader)?;
    let plan = progressive_plan(
        reader,
        container,
        total_len,
        opts.damaged_units,
        &specs,
        movie,
    )?;
    rewind(reader)?;
    let mut stream = CliStream::start(specs, movie, &starts, opts, emit, Some(plan), keys)?;
    drive_seekable(
        reader,
        container,
        total_len,
        opts.damaged_units,
        &mut |event, _| stream.event(event, emit),
    )?;
    stream.finish(emit)
}

/// The progressive plan's view of one demux event: a kept track's sample, or a
/// timeline break, which the plan maps onto the continuing `stts` timeline
/// ([`PlanPass`]) exactly as the mux stage it plans for maps it in-band.
fn plan_input(kept: &[TrackId], event: DemuxEvent) -> Option<MuxInput> {
    match event {
        DemuxEvent::Sample { track_id, sample } if kept.contains(&track_id) => {
            Some(MuxInput::Sample {
                track: track_id,
                sample,
            })
        }
        DemuxEvent::Discontinuity { track, .. } => Some(MuxInput::Discontinuity { track }),
        _ => None,
    }
}

/// The plan pass: record every sample's descriptor of the `specs` tracks (no
/// coded bytes held).
fn progressive_plan<R: Read + Seek>(
    reader: &mut R,
    container: Container,
    total_len: Option<u64>,
    damaged_units: UnitLossPolicy,
    specs: &[TrackSpec],
    movie: Timescale,
) -> CliResult<isobmff::plan::OwnedPlan> {
    let mut pass = PlanPass::new(movie, isobmff_limits());
    for spec in specs {
        pass.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)?;
    }
    let kept: Vec<TrackId> = specs.iter().map(|spec| spec.track_id).collect();
    let mut failure: Option<CliError> = None;
    drive_seekable(
        reader,
        container,
        total_len,
        damaged_units,
        &mut |event, _| {
            if failure.is_none()
                && let Some(input) = plan_input(&kept, event)
                && let Err(error) = pass.feed(input, Instant::ZERO)
            {
                failure = Some(error.into());
            }
            Ok(())
        },
    )?;
    if let Some(error) = failure {
        return Err(error);
    }
    pass.finish()?;
    Ok(pass.poll().ok_or(crate::Error::InvalidInput(
        "progressive: the plan pass produced no plan",
    ))?)
}

// ---------------------------------------------------------------------------
// Manifest rendering and measurement
// ---------------------------------------------------------------------------

/// Render the CMAF-HLS media playlist for `segments`: one `#EXTINF` per
/// segment, each pointing at `seg{i}.m4s` (a media-only `styp`+`moof`+`mdat`
/// file) with an `#EXT-X-MAP` naming the init segment.
///
/// Each `#EXTINF` is the segment's own duration as the segmenter states it
/// (the preferred media type's span, see
/// [`crate::segmenter::choose_anchor`]) and `#EXT-X-TARGETDURATION` is the
/// ceiling of the largest of them (RFC 8216 §4.3.3.1). A segment the segmenter
/// cut after a timeline break carries `#EXT-X-DISCONTINUITY` (RFC 8216
/// §4.3.2.3); the playlist is complete (`#EXT-X-ENDLIST`), so
/// `#EXT-X-DISCONTINUITY-SEQUENCE` stays `0` — no discontinuous segment has
/// rolled off (RFC 8216 §4.3.3.3).
///
/// # Errors
/// [`Error::InvalidInput`](crate::Error::InvalidInput) if a duration does not
/// fit [`broadcast_hls::DecimalSeconds`], or if there are no segments.
fn render_cmaf_hls_playlist(segments: &[MeasuredSegment]) -> CliResult<String> {
    use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};

    if segments.is_empty() {
        return Err(
            crate::Error::InvalidInput("cannot render an HLS playlist with no segments").into(),
        );
    }

    let segs = segments
        .iter()
        .enumerate()
        .map(|(i, segment)| {
            Ok(MediaSegment {
                uri: format!("seg{i}.m4s"),
                duration: DecimalSeconds::new(segment.secs).map_err(|_| {
                    crate::Error::invalid_config(
                        "segment duration",
                        "must be finite and non-negative",
                    )
                })?,
                discontinuous: segment.discontinuous,
                map: Some(broadcast_hls::MapTag {
                    uri: String::from(HLS_INIT_FILE),
                    byte_range: None,
                    extra_attrs: Vec::new(),
                }),
                ..Default::default()
            })
        })
        .collect::<CliResult<Vec<_>>>()?;

    let max_secs = segments
        .iter()
        .map(|segment| segment.secs)
        .fold(0.0f64, f64::max)
        .max(1.0);
    let target_duration = u32::try_from(max_secs.ceil() as u64).unwrap_or(u32::MAX);

    let playlist = MediaPlaylist {
        version: HLS_CMAF_VERSION,
        target_duration,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: segs,
        endlist: true,
        ..Default::default()
    };
    playlist
        .to_m3u8()
        .map_err(|error| crate::Error::HlsAttrValue(error).into())
}

fn render_ll_hls_playlist(
    segments: &[broadcast_hls::MediaSegment],
    part_target: Duration,
) -> CliResult<String> {
    use broadcast_hls::{DecimalSeconds, LowLatencyConfig, MediaPlaylist};

    let first = segments.first().ok_or(crate::Error::InvalidInput(
        "cannot render an HLS playlist with no segments",
    ))?;
    let first_seq = first
        .uri
        .strip_prefix("seg")
        .and_then(|rest| rest.strip_suffix(".m4s"))
        .and_then(|number| number.parse::<u64>().ok())
        .ok_or(crate::Error::InvalidInput(
            "ll-hls: a segment URI does not carry its sequence number",
        ))?;
    let max_secs = segments
        .iter()
        .map(|segment| segment.duration.get())
        .fold(0.0f64, f64::max)
        .max(1.0);
    let target_duration = u32::try_from(max_secs.ceil() as u64).unwrap_or(u32::MAX);
    let low_latency = LowLatencyConfig::default()
        .with_part_target(DecimalSeconds::from_duration(part_target))
        .with_part_hold_back(DecimalSeconds::from_duration_scaled(
            part_target,
            LL_HLS_PART_HOLD_BACK_TARGETS,
        ))
        .with_can_block_reload(false);
    let playlist = MediaPlaylist {
        version: HLS_CMAF_VERSION,
        target_duration,
        msn: broadcast_hls::MediaSequence::new(first_seq),
        segments: segments.to_vec(),
        endlist: true,
        low_latency: Some(low_latency),
        ..Default::default()
    };
    playlist
        .to_m3u8()
        .map_err(|error| crate::Error::HlsAttrValue(error).into())
}

/// The largest `trun` sample-duration sum in a media segment, in its track's
/// media timescale — the segment's own decoded span.
///
/// # Errors
/// [`Error::InvalidInput`](crate::Error::InvalidInput) when no `moof`/`trun`
/// can be parsed.
/// How far past its first decode time a run of samples is still presented: the
/// latest of each sample's decode position plus composition offset plus
/// duration, in the track's timescale. A reordered video track presents its
/// last picture later than its last decode time ends.
fn presentation_ticks(samples: &[Sample]) -> CliResult<u64> {
    let mut position = 0u64;
    let mut latest = 0u64;
    for sample in samples {
        let duration = u64::from(
            sample
                .timing
                .and_then(|timing| timing.duration())
                .unwrap_or(0),
        );
        let offset = i64::from(sample.composition_offset()?.unwrap_or(0));
        let presented = position
            .saturating_add_signed(offset)
            .saturating_add(duration);
        latest = latest.max(presented);
        position = position.saturating_add(duration);
    }
    Ok(latest)
}

fn segment_ticks(segment: &[u8]) -> CliResult<u64> {
    use isobmff::box_types::parse_box;
    use isobmff::movie_fragment::MovieFragmentBox;

    let mut remaining = segment;
    while !remaining.is_empty() {
        let (bx, consumed) = parse_box(remaining)
            .map_err(|_| crate::Error::InvalidInput("media segment box could not be parsed"))?;
        if bx.header.box_type.is(&isobmff::segments::MOOF) {
            let moof = MovieFragmentBox::parse_body_budgeted(bx.body, &mut {
                isobmff_limits().max_zero_width_trun_samples
            })
            .map_err(|_| crate::Error::InvalidInput("moof box could not be parsed"))?;
            let mut longest = 0u64;
            for traf in &moof.traf {
                let mut ticks = 0u64;
                for run in &traf.trun {
                    for sample in &run.samples {
                        ticks += u64::from(sample.sample_duration.unwrap_or(0));
                    }
                }
                if ticks > longest {
                    longest = ticks;
                }
            }
            return Ok(longest);
        }
        if consumed == 0 || consumed > remaining.len() {
            break;
        }
        remaining = &remaining[consumed..];
    }
    Err(
        crate::Error::InvalidInput("media segment carries no moof: cannot derive its duration")
            .into(),
    )
}

// ---------------------------------------------------------------------------
// I/O driver (called by main.rs)
// ---------------------------------------------------------------------------

/// The path that means standard input, or standard output.
const STDIN_INPUT: &str = "-";

/// Resolve the input path from the positional or `-i` flag.
fn input_path(args: &Args) -> &Path {
    args.in_positional
        .as_deref()
        .or(args.input.as_deref())
        .unwrap_or_else(|| Path::new(STDIN_INPUT))
}

/// Resolve the output format from `-f` or the output extension.
fn resolve_format(args: &Args) -> CliResult<OutputFormat> {
    if let Some(format) = args.format {
        return Ok(format.into());
    }
    args.output
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(OutputFormat::from_extension)
        .ok_or(CliError::UndeterminedFormat)
}

/// Stream the input through the hub and write the output(s) as they arrive.
/// Returns the detected container + chosen format for the caller to report.
pub fn run(args: Args) -> CliResult<(Container, OutputFormat)> {
    let format = resolve_format(&args)?;
    let mut data_identity = DataIdentityMap::new();
    for argument in &args.data_identity {
        let (track, identity) = parse_data_identity_argument(argument)?;
        data_identity.insert(track, identity);
    }
    let opts = Opts {
        format,
        segment_duration: args.segment_duration,
        low_latency: args.ll,
        utc_timing_url: args.utc_timing_url.clone(),
        tracks: args.tracks.iter().copied().map(TrackId::new).collect(),
        data_identity,
        damaged_units: args.damaged_units,
    };
    let in_path = input_path(&args).to_path_buf();
    let from_stdin = in_path == Path::new(STDIN_INPUT);
    let to_stdout = args.output == Path::new(STDIN_INPUT);
    let manifest = matches!(
        format,
        OutputFormat::Hls
            | OutputFormat::LlHls
            | OutputFormat::TsHls
            | OutputFormat::Dash
            | OutputFormat::Smooth
    );
    let mut emit: Box<dyn Emit> = if to_stdout {
        if manifest {
            return Err(CliError::ManifestToStdout);
        }
        Box::new(StdoutEmit::new())
    } else {
        Box::new(FileEmit::new(&args.output))
    };

    #[cfg(feature = "cenc")]
    let keys = if args.decrypt {
        Some(decrypt_keys::key_map(&args.keys)?)
    } else {
        None
    };
    #[cfg(not(feature = "cenc"))]
    let keys = no_keys();

    let container;
    if from_stdin {
        if format == OutputFormat::Progressive {
            return Err(crate::Error::ProgressiveNeedsReplayableInput.into());
        }
        let mut stdin = std::io::stdin();
        let (detected, prefix) = probe_reader(&mut stdin)?;
        container = detected;
        #[cfg(feature = "cenc")]
        if keys.is_some() && container != Container::Mp4 {
            return Err(crate::Error::InvalidInput(
                "--decrypt only applies to CENC-protected MP4/CMAF input",
            )
            .into());
        }
        let mut reader = PrefixReader {
            prefix,
            pos: 0,
            inner: stdin,
        };
        run_forward_keyed(&mut reader, container, &opts, &mut *emit, keys)?;
    } else {
        let mut file = File::open(&in_path)?;
        let len = file.metadata().ok().map(|metadata| metadata.len());
        let (detected, _prefix) = probe_reader(&mut file)?;
        container = detected;
        #[cfg(feature = "cenc")]
        if keys.is_some() && container != Container::Mp4 {
            return Err(crate::Error::InvalidInput(
                "--decrypt only applies to CENC-protected MP4/CMAF input",
            )
            .into());
        }
        rewind(&mut file)?;
        run_seekable_keyed(&mut file, container, len, &opts, &mut *emit, keys)?;
    }
    Ok((container, format))
}

/// Content-key handling for `--decrypt`.
#[cfg(feature = "cenc")]
mod decrypt_keys {
    use super::{CliResult, parse_key};
    use crate::cenc_decrypt::KeyMap;

    /// Parse every `--key <KID>:<key>` argument into a [`KeyMap`].
    pub(super) fn key_map(keys: &[String]) -> CliResult<KeyMap> {
        let mut map = KeyMap::new();
        for spec in keys {
            let (kid, key) = parse_key(spec)?;
            map.insert(kid, key);
        }
        Ok(map)
    }
}

/// The no-`--decrypt` key set.
#[cfg(feature = "cenc")]
fn no_keys() -> DecryptKeys {
    None
}

/// The no-`--decrypt` key set (the `cenc` feature is off, so there is none).
#[cfg(not(feature = "cenc"))]
fn no_keys() -> DecryptKeys {
    None
}

// ---------------------------------------------------------------------------
// CENC decrypt (feature-gated)
// ---------------------------------------------------------------------------

/// Parse a `<32-hex-KID>:<32-hex-key>` string into a `(kid, key)` byte pair.
#[cfg(feature = "cenc")]
fn parse_key(spec: &str) -> CliResult<([u8; KEY_ID_LEN], [u8; KEY_ID_LEN])> {
    let (kid_hex, key_hex) = spec
        .split_once(':')
        .ok_or_else(|| CliError::BadKey(redact_key_spec(spec)))?;
    let kid = parse_hex16(kid_hex).ok_or_else(|| CliError::BadKey(redact_key_spec(spec)))?;
    let key = parse_hex16(key_hex).ok_or_else(|| CliError::BadKey(redact_key_spec(spec)))?;
    Ok((kid, key))
}

/// Parse exactly [`KEY_ID_HEX_LEN`] hex chars into a [`KEY_ID_LEN`]-byte array.
#[cfg(feature = "cenc")]
fn parse_hex16(s: &str) -> Option<[u8; KEY_ID_LEN]> {
    let mut out = [0u8; KEY_ID_LEN];
    broadcast_common::hex::hex_decode_into(s.trim(), &mut out).ok()?;
    Some(out)
}

/// The Matroska hostile-input caps stated here (the library supplies none).
const MKV_MAX_DEPTH: u32 = 32;
const MKV_MAX_ELEMENT_BYTES: u64 = 256 * 1024 * 1024;
const MKV_MAX_CHILDREN: u32 = 1_000_000;
const MKV_MAX_MASTER_BYTES: u64 = 16 * 1024 * 1024;
const MKV_MAX_TRACKS: u32 = 256;
const MKV_MAX_LACE_FRAMES: u32 = 256;
const MKV_MAX_CUES: u32 = 1_000_000;
const MKV_MAX_CLUSTERS: u32 = 1_000_000;
const MKV_MAX_BLOCK_HEADER_BYTES: u64 = 64 * 1024;
const MKV_MAX_READ_BYTES: u64 = 1024 * 1024;
const MKV_MAX_RESYNC_BYTES: u64 = 1024 * 1024;

fn matroska_limits() -> broadcast_matroska::Limits {
    broadcast_matroska::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(MKV_MAX_DEPTH)
        .with_max_element_bytes(MKV_MAX_ELEMENT_BYTES)
        .with_max_children(MKV_MAX_CHILDREN)
        .with_max_master_bytes(MKV_MAX_MASTER_BYTES)
        .with_max_tracks(MKV_MAX_TRACKS)
        .with_max_lace_frames(MKV_MAX_LACE_FRAMES)
        .with_max_cues(MKV_MAX_CUES)
        .with_max_clusters(MKV_MAX_CLUSTERS)
        .with_max_block_header_bytes(MKV_MAX_BLOCK_HEADER_BYTES)
        .with_max_read_bytes(MKV_MAX_READ_BYTES)
        .with_max_resync_bytes(MKV_MAX_RESYNC_BYTES)
}

#[cfg(test)]
mod data_identity_tests {
    use super::{parse_data_identity, parse_data_identity_argument};
    use crate::ir::{DataCarriage, DataIdentity};

    #[test]
    fn every_documented_form_parses() {
        assert_eq!(
            parse_data_identity("ts:6"),
            Some(DataIdentity::Ts {
                stream_type: 6,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            })
        );
        assert_eq!(
            parse_data_identity("ts:134:0A0B"),
            Some(DataIdentity::Ts {
                stream_type: 134,
                descriptors: vec![0x0A, 0x0B],
                carriage: DataCarriage::Pes,
            })
        );
        assert_eq!(
            parse_data_identity("mp4:meta:0000001467706d64"),
            Some(DataIdentity::Mp4 {
                handler: *b"meta",
                sample_entry: bytes::Bytes::from_static(&[0, 0, 0, 0x14, b'g', b'p', b'm', b'd']),
            })
        );
        assert_eq!(
            parse_data_identity("matroska:S_TEXT/UTF8:4142"),
            Some(DataIdentity::Matroska {
                codec_id: String::from("S_TEXT/UTF8"),
                codec_private: bytes::Bytes::from_static(&[0x41, 0x42]),
            })
        );
    }

    #[test]
    fn malformed_forms_are_none_or_a_typed_error() {
        assert_eq!(parse_data_identity("ts"), None);
        assert_eq!(parse_data_identity("ts:256"), None);
        assert_eq!(parse_data_identity("ts:6:0"), None);
        assert_eq!(parse_data_identity("mp4:met:00"), None);
        assert_eq!(parse_data_identity("mp4:meta:"), None);
        assert_eq!(parse_data_identity("matroska:"), None);
        assert_eq!(parse_data_identity("mkv:x"), None);
        assert!(parse_data_identity_argument("not-a-track=ts:6").is_err());
        assert!(parse_data_identity_argument("4").is_err());
        assert_eq!(
            parse_data_identity_argument("4=ts:6").expect("valid"),
            (
                broadcast_core::ids::TrackId::new(4),
                DataIdentity::Ts {
                    stream_type: 6,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                }
            )
        );
    }
}

#[cfg(all(test, feature = "cenc"))]
mod parse_hex16_tests {
    use super::parse_hex16;

    /// 32 BYTES but not 32 hex chars: `"a" + 15 × "é" + "b"`. The old
    /// `&s[i * 2..i * 2 + 2]` slice cuts the first `é` in half and panics.
    #[test]
    fn non_ascii_input_of_the_right_byte_length_is_none_not_a_panic() {
        let s = format!("a{}b", "é".repeat(15));
        assert_eq!(s.len(), 32);
        assert_eq!(parse_hex16(&s), None);
    }

    /// `u8::from_str_radix("+1", 16)` is `Ok(1)`, so the old parser accepted a
    /// sign in place of a hex digit.
    #[test]
    fn a_sign_is_not_a_hex_digit() {
        assert_eq!(parse_hex16(&"+1".repeat(16)), None);
        assert_eq!(parse_hex16(&"-1".repeat(16)), None);
    }

    #[test]
    fn valid_key_still_parses_and_whitespace_is_trimmed() {
        let hex = "0102030405060708090a0b0c0d0e0f10";
        assert_eq!(
            parse_hex16(&format!("  {hex}\n")),
            Some([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(parse_hex16("0102"), None);
    }
}

#[cfg(all(test, feature = "cenc"))]
mod key_redaction_tests {
    //! W8/W-CSA-4 adversarial review: `CliError::BadKey` must never carry the
    //! key half of a malformed `--key` argument, through any of the three
    //! ways `parse_key` can reject one.
    use super::*;

    const KID_HEX: &str = "0102030405060708090a0b0c0d0e0f10";
    const KEY_HEX: &str = "aabbccddeeff00112233445566778899";

    #[test]
    fn missing_separator_reports_length_only() {
        // No `:` at all — `kid_part` (the whole string) is not 32 hex chars.
        let spec = format!("{KID_HEX}{KEY_HEX}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(KEY_HEX),
            "Display leaked key hex: {display}"
        );
        assert!(!debug.contains(KEY_HEX), "Debug leaked key hex: {debug}");
        assert!(
            !display.contains(KID_HEX),
            "no separator means no verified KID half either"
        );
    }

    #[test]
    fn malformed_kid_half_reports_length_only() {
        // KID half is present but not valid hex — must not fall back to
        // printing the raw string (which would still carry the key half).
        let spec = format!("not-32-hex-chars:{KEY_HEX}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(KEY_HEX),
            "Display leaked key hex: {display}"
        );
        assert!(!debug.contains(KEY_HEX), "Debug leaked key hex: {debug}");
    }

    #[test]
    fn malformed_key_half_still_redacts_and_keeps_the_kid() {
        // KID half is valid; only the key half is malformed. The KID is not
        // secret and may appear; the (malformed) key half must not.
        let bad_key_half = "not-32-hex-chars-either";
        let spec = format!("{KID_HEX}:{bad_key_half}");
        let err = parse_key(&spec).unwrap_err();
        let display = format!("{err}");
        let debug = format!("{err:?}");
        assert!(
            !display.contains(bad_key_half),
            "Display leaked the key half: {display}"
        );
        assert!(
            !debug.contains(bad_key_half),
            "Debug leaked the key half: {debug}"
        );
        assert!(
            display.contains(KID_HEX),
            "the KID half is not secret: {display}"
        );
    }

    #[test]
    fn well_formed_key_parses_without_going_through_bad_key() {
        let spec = format!("{KID_HEX}:{KEY_HEX}");
        assert!(parse_key(&spec).is_ok());
    }

    #[test]
    fn unsupported_container_message_has_no_whitespace_run() {
        let msg = format!("{}", CliError::UnsupportedContainer("ogg"));
        assert_eq!(
            msg,
            "unsupported input container ogg: this CLI demuxes MPEG-TS, \
             MP4/CMAF, MPEG-PS, WebM/Matroska and FLV"
        );
    }
}

#[cfg(test)]
mod headend_preset_pins {
    use super::*;
    use test_harness::values::nz;

    const MIB: usize = 1 << 20;
    const MIB_U64: u64 = 1 << 20;

    #[test]
    fn the_binary_runs_under_these_headend_values() {
        assert_eq!(
            isobmff_limits(),
            isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_depth(16)
                .with_max_moov_bytes(256 * MIB_U64)
                .with_max_samples_per_track(50_000_000)
                .with_max_sample_bytes(64 << 20)
                .with_max_fragment_bytes(64 * MIB_U64)
                .with_max_metadata_item_bytes(16 * MIB_U64)
                .with_max_items(1 << 24)
                .with_max_properties(1 << 24)
                .with_max_references(1 << 24)
                .with_max_fragment_samples(1 << 30)
                .with_max_item_ranges(1 << 24)
                .with_max_zero_width_trun_samples(1 << 20)
                .with_max_remembered_indexes(16)
                .with_max_carried_box_bytes(16 * MIB_U64)
                .with_max_resync_scan_bytes(1024 * MIB_U64)
                .with_max_mdat_ranges_per_fragment(1 << 16)
                .with_max_top_level_boxes(1 << 20)
        );
        assert_eq!(
            pending_limits(),
            PendingLimits {
                max_samples: nz(7200),
                max_bytes: nz(512 * MIB),
            }
        );
        let timings = ts_hls_timings();
        assert_eq!(
            (timings.max_pcr_fill, timings.catch_up_hold),
            (Duration::from_secs(10), Duration::from_secs(1))
        );
        assert_eq!(
            interleave_limits(),
            InterleaveLimits {
                max_held_samples: nz(1 << 16),
                max_held_bytes: nz(64 * MIB),
            }
        );
        assert_eq!(
            flv_limits(),
            crate::FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_amf0(
                    rtmp_runtime::amf0::Amf0Limits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_depth(32)
                        .with_max_values(4096)
                )
                .with_max_resync_bytes(nz(MIB))
        );
        assert_eq!(
            ts_demux_limits(),
            TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_unit_bytes(nz(64 * MIB))
                .with_max_probe_backlog_bytes(64 * MIB)
                .with_max_probe_backlog_total_bytes(64 * MIB)
                .with_max_unattributed_bytes(64 * MIB)
                .with_max_degraded_events(1 << 20)
                .with_max_programs(512)
                .with_max_es_pids(2048)
                .with_max_pes_total_bytes(64 * MIB)
                .with_damaged_units(crate::UnitLossPolicy::Drop)
                .with_damaged_units(UnitLossPolicy::DeliverFlagged)
        );
        assert_eq!(
            ps_demux_limits(),
            PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_probe_bytes(MIB)
                .with_max_held_samples(4096)
                .with_max_held_bytes(256 * MIB)
                .with_max_total_held_bytes(512 * MIB)
                .with_max_streams(256)
                .with_max_unit_bytes(64 * MIB)
                .with_fallback_frame_duration(3600)
                .with_scanner(
                    mpeg_ps::PsLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES)
                )
        );
    }
}
