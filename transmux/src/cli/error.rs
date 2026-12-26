use super::*;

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
    /// A `--key-file` or `--key-env` could not be read. Names the source,
    /// never the key material.
    #[error("content keys: {0}")]
    KeySource(String),
    /// `--encrypt` needs exactly one content key.
    #[error("--encrypt needs exactly one content key, got {0}")]
    EncryptKeyCount(usize),
    /// `--encrypt` was asked of an output with no carriage for common
    /// encryption.
    #[error("--encrypt cannot write {0}: use cmaf, hls, ll-hls or dash")]
    EncryptOutput(&'static str),
    /// `--encrypt` replays the input to settle the track set, so it cannot
    /// read standard input.
    #[error("--encrypt needs an input file, not standard input")]
    EncryptNeedsFileInput,
    /// The operating system gave no random bytes for the IV.
    #[error("no random bytes for the encryption IV")]
    NoRandomness,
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
