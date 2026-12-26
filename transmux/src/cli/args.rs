use super::*;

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
    pub(crate) fn from_extension(ext: &str) -> Option<Self> {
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

    /// A content key as `<16-byte-KID-hex>:<16-byte-key-hex>` (repeatable), for
    /// `--decrypt` or `--encrypt`. An argument is visible to other users of the
    /// machine; prefer `--key-file` or `--key-env`.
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
pub(crate) fn redact_key_spec(spec: &str) -> String {
    let kid_part = spec.split_once(':').map(|(k, _)| k).unwrap_or(spec);
    let is_kid_hex =
        kid_part.len() == KEY_ID_HEX_LEN && kid_part.bytes().all(|b| b.is_ascii_hexdigit());
    if is_kid_hex {
        format!("{kid_part}:<redacted>")
    } else {
        format!("<{}-byte argument>", spec.len())
    }
}

/// The encryption and key-source flags of the `transmux` command, flattened
/// beside [`Args`] by the binary and taken by [`run_with`]; [`run`] decrypts
/// and packages exactly as before.
#[cfg(feature = "cenc")]
#[derive(Debug, Clone, Default, clap::Args)]
#[non_exhaustive]
pub struct EncryptArgs {
    /// Encrypt the output with this scheme (`cenc` or `cbcs`), using the one
    /// content key given by `--key`, `--key-file` or `--key-env`. The output
    /// must be CMAF, HLS, LL-HLS or DASH; a container with no carriage for
    /// common encryption is refused.
    #[arg(long = "encrypt", value_name = "SCHEME", conflicts_with = "decrypt")]
    pub encrypt: Option<EncryptSchemeArg>,

    /// A file of content keys, one `<KID-hex>:<key-hex>` per line (blank lines
    /// and lines starting with `#` are skipped); repeatable. For `--decrypt` or
    /// `--encrypt`.
    #[arg(long = "key-file", value_name = "PATH")]
    pub key_files: Vec<PathBuf>,

    /// The name of an environment variable holding content keys as
    /// `<KID-hex>:<key-hex>`, several separated by commas; repeatable. For
    /// `--decrypt` or `--encrypt`.
    #[arg(long = "key-env", value_name = "VAR")]
    pub key_envs: Vec<String>,
}

/// The protection schemes `--encrypt` offers.
#[cfg(feature = "cenc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[non_exhaustive]
pub enum EncryptSchemeArg {
    /// AES-CTR full-sample/subsample (`cenc`).
    Cenc,
    /// AES-CBC pattern (`cbcs`).
    Cbcs,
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
