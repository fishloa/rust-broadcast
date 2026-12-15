//! Error type returned by every parser and builder in this crate.

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::WireError;
use broadcast_core::ids::TrackId;

use crate::ir::AbandonReason;
use thiserror::Error;

/// Crate-wide result alias.
pub type Result<T> = core::result::Result<T, Error>;

/// Error variants that parsers + builders can return.
///
/// Spec references inside `#[error(...)]` strings quote clauses from
/// ISO/IEC 14496-12:2026 (§4.2) where applicable.
// No longer `Eq` (only `PartialEq`): `Error::HlsAttrValue` wraps
// `broadcast_hls::Error`, which itself carries a non-`Eq` `f64` (issue
// #1140 T12 decimal validation).
#[derive(Debug, Error, PartialEq, Clone)]
#[non_exhaustive]
pub enum Error {
    /// Input buffer was shorter than the smallest valid encoding for the type.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),

    /// A caller's damage policy refused a report a reader produced: the
    /// error carries the same `broadcast_core::damage::Damage` the reader
    /// would otherwise have published.
    #[error(transparent)]
    Damage(#[from] broadcast_core::damage::DamageError),

    /// Box size was declared as 1 (triggers largesize) but fewer than 8 bytes available.
    #[error("largesize indicated but buffer too short: need {need}, have {have}")]
    #[non_exhaustive]
    LargesizeBufferTooShort {
        /// Bytes required for largesize.
        need: usize,
        /// Bytes actually available.
        have: usize,
    },

    /// Box type was 'uuid' but fewer than the required 16 bytes of usertype available.
    #[error("uuid box indicated but buffer too short: need {need}, have {have}")]
    #[non_exhaustive]
    UuidBufferTooShort {
        /// Bytes required for usertype.
        need: usize,
        /// Bytes actually available.
        have: usize,
    },

    /// A box claimed a size smaller than its header, which is impossible.
    #[error("box size {size} is smaller than header ({header_size} bytes)")]
    #[non_exhaustive]
    BoxSizeUnderflow {
        /// Declared size.
        size: u64,
        /// Minimum header bytes.
        header_size: usize,
    },

    /// Write buffer passed to `serialize_into` was smaller than `serialized_len()`.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),

    /// A field had an invalid or reserved value.
    #[error(transparent)]
    InvalidValue(#[from] broadcast_core::error::InvalidValue),

    /// The XML writer refused an event while building a PlayReady
    /// WRMHEADER; the string is the writer's message.
    #[cfg(feature = "std")]
    #[error("WRMHEADER write failed: {message}")]
    #[non_exhaustive]
    Wrmheader {
        /// The writer's message.
        message: String,
    },

    /// The XML writer refused an event while rendering a manifest.
    #[cfg(feature = "std")]
    #[error(transparent)]
    ManifestWrite(#[from] broadcast_smooth::ManifestWriteError),

    /// A codec bitstream parser or stream-format converter error this crate
    /// has no direct equivalent for (the `broadcast-bitstream` layer below
    /// this crate). The variants with an exact counterpart are mapped onto
    /// them by `From`, so a caller's existing `BufferTooShort`/`InvalidValue`
    /// match keeps its meaning.
    #[error(transparent)]
    Bitstream(broadcast_bitstream::Error),

    /// A KLV triplet, BER length or Local Set failure (SMPTE ST 336 / MISB
    /// ST 0601 framing).
    #[error(transparent)]
    Klv(#[from] broadcast_common::klv::KlvError),

    /// A field was missing or structurally invalid.
    #[error(transparent)]
    InvalidField(#[from] broadcast_core::error::InvalidField),

    /// A box did not carry the four-CC the parser expected.
    #[error("unexpected box: expected {expected}")]
    #[non_exhaustive]
    UnexpectedBox {
        /// The four-CC (or description) the parser required.
        expected: &'static str,
    },

    /// A caller-supplied argument violated a documented precondition (e.g. an
    /// empty track list or a non-positive segment duration passed to the
    /// [`Segmenter`](crate::segmenter::Segmenter)).
    #[error("invalid input: {0}")]
    InvalidInput(&'static str),

    /// A caller-supplied configuration value breaks a rule the operation
    /// states. The field name and the rule are fixed strings so a caller can
    /// branch on them and change its settings; the value is never guessed or
    /// repaired by the library.
    #[error("invalid {field}: {rule}")]
    #[non_exhaustive]
    InvalidConfig {
        /// The configuration field the caller supplied.
        field: &'static str,
        /// The rule that field breaks.
        rule: &'static str,
    },

    /// A stage was fed an input form its mode does not accept (an absolute
    /// range to a forward-only reader, or a sequential chunk to a seekable
    /// one). The caller must construct the stage for the source it has.
    #[error("{stage} does not accept {input} in this mode")]
    #[non_exhaustive]
    InputModeMismatch {
        /// The stage that refused the input.
        stage: &'static str,
        /// The input form it was fed.
        input: &'static str,
    },

    /// A stage was fed after `finish`, or after it reported end of input.
    /// The caller must stop feeding it; the bytes are refused, not silently
    /// dropped.
    #[error("stage was fed after finish or end of input")]
    #[non_exhaustive]
    FedAfterFinish,

    /// A segmenter or muxer declares its track set at construction and cannot
    /// accept a new announcement or a removal mid-stream. The caller must
    /// start a new stage for the new set.
    #[error("{stage} cannot change its track set mid-stream")]
    #[non_exhaustive]
    TrackSetFixed {
        /// The stage that refused the change.
        stage: &'static str,
    },

    /// A caller removed a track that the output format cannot withdraw (its
    /// header, playlist or program already names it).
    #[error("{stage} cannot carry a track removed mid-stream")]
    #[non_exhaustive]
    TrackRemovalNotCarried {
        /// The stage that refused the removal.
        stage: &'static str,
    },

    /// A test-harness `Repackage::run` window
    /// held more bytes than the caller's cap before its lower edge reached a
    /// random-access point. Raise the cap with
    /// the `max_hold_bytes` of `Repackage::trim`.
    #[error(
        "repackage: a time window held more than {limit} bytes before its lower edge reached a keyframe"
    )]
    #[non_exhaustive]
    RepackageWindowHoldExceeded {
        /// The caller's cap, in bytes.
        limit: u64,
    },

    /// A stage or segmenter was given two tracks with the same `track_id`.
    /// The ID must name one track in every mux or segment, so the caller must
    /// renumber one of them.
    #[error("duplicate track id {track}")]
    #[non_exhaustive]
    DuplicateTrack {
        /// The duplicated track ID.
        track: TrackId,
    },

    /// A muxer, segmenter or manifest renderer was asked to work with no
    /// tracks at all: there is nothing to describe or carry.
    #[error("no tracks to package")]
    #[non_exhaustive]
    NoTracks,

    /// Every declared Matroska track was abandoned, so there is nothing the
    /// demuxer can announce. Each entry names the dropped track, its
    /// abandonment reason and, for a configuration failure, the wire cause.
    /// A track that was announced with no samples is playable and does not
    /// produce this error.
    #[error("matroska: every track was dropped: {causes:?}")]
    #[non_exhaustive]
    NoMatroskaPlayableTrack {
        /// Every dropped track, its abandonment reason and, for a codec
        /// configuration failure, the wire cause.
        causes: Vec<AbandonedTrack>,
    },

    /// The TS muxer ran out of elementary PIDs below the 13-bit limit.
    #[error("elementary PID space exhausted")]
    #[non_exhaustive]
    PidSpaceExhausted,

    /// A [`RebaseStage`](crate::rebase::RebaseStage) built with an exact
    /// origin was fed a sample of a track the origin does not name.
    #[error("rebase: no origin was supplied for track {track}")]
    #[non_exhaustive]
    RebaseMissingOrigin {
        /// The track whose first sample arrived without an origin.
        track: TrackId,
    },

    /// A [`RebaseStage`](crate::rebase::RebaseStage) start window buffered
    /// more than its caller-supplied byte cap before it could name an origin.
    #[error("rebase: start window exceeded its {cap}-byte cap")]
    #[non_exhaustive]
    RebaseWindowOverflow {
        /// The caller's `max_bytes` cap.
        cap: u64,
    },

    /// A stage or segmenter was fed a sample, or asked about a track, that was
    /// never announced to it: the caller broke the announce-before-sample
    /// contract and can drop the track and carry on.
    #[error("no track announcement for track {track}")]
    #[non_exhaustive]
    UnannouncedTrack {
        /// The unannounced track.
        track: TrackId,
    },

    /// `set_start_decode_time` was called for a track that has already taken
    /// samples: its decode clock is running and cannot be rewound.
    #[error("track {track} has already started; its start decode time can no longer be set")]
    #[non_exhaustive]
    TrackAlreadyStarted {
        /// The track that has started.
        track: TrackId,
    },

    /// A [`MuxChain`](crate::mux_stage::MuxChain) held more sample bytes than
    /// its caller's cap while it waited for a transform to settle the track
    /// set. Raise the cap with
    /// the `hold_limit` of [`MuxChain::new`](crate::mux_stage::MuxChain::new).
    #[error("a transform held more than {limit} bytes before the track set settled")]
    #[non_exhaustive]
    TransformHoldExceeded {
        /// The caller's cap, in bytes.
        limit: u64,
    },

    /// A codec seam call failed inside a
    /// [`TranscodeStage`](crate::transcode::TranscodeStage). The seam's own
    /// error is carried whole, naming the track it happened on.
    #[cfg(feature = "codec")]
    #[error("transcode: track {track}: {source}")]
    #[non_exhaustive]
    Transcode {
        /// The track being transcoded.
        track: TrackId,
        /// The seam's error, unchanged.
        #[source]
        source: broadcast_codec::CodecError,
    },

    /// A [`CodecParameters`](broadcast_codec::CodecParameters) or
    /// [`TrackSpec`](crate::TrackSpec) has no counterpart on the other side of
    /// the seam: the codec's parameters carry something this crate's track
    /// description cannot state, or the reverse. Never guessed.
    #[cfg(feature = "codec")]
    #[error("transcode: {what} cannot be expressed across the codec seam")]
    #[non_exhaustive]
    TranscodeUnrepresentable {
        /// What could not be carried.
        what: &'static str,
    },

    /// A [`TranscodeStage`](crate::transcode::TranscodeStage) reached end of
    /// stream while its encoder still reports no output parameters, so no
    /// track could be announced for its output.
    #[cfg(feature = "codec")]
    #[error("transcode: the encoder reported no parameters by end of stream for track {track}")]
    #[non_exhaustive]
    TranscodeNoParameters {
        /// The track being transcoded.
        track: TrackId,
    },

    /// The source re-announced the track being transcoded with parameters the
    /// decoder was not built for. The seam's [`Decoder`] cannot be rebuilt
    /// mid-track, so the stage refuses rather than decode a stream with the
    /// wrong configuration.
    ///
    /// [`Decoder`]: broadcast_codec::Decoder
    #[cfg(feature = "codec")]
    #[error(
        "transcode: the source re-announced track {track} with parameters the decoder was not built for"
    )]
    #[non_exhaustive]
    TranscodeSourceChanged {
        /// The re-announced track.
        track: TrackId,
    },

    /// A [`TranscodeStage`](crate::transcode::TranscodeStage) held more sample
    /// bytes than its caller's cap while it waited for the encoder to report
    /// its parameters. Raise the cap with
    /// the `pending_limit` of [`TranscodeStage::new`](crate::transcode::TranscodeStage::new).
    #[cfg(feature = "codec")]
    #[error("transcode: held more than {limit} bytes before the encoder reported its parameters")]
    #[non_exhaustive]
    TranscodePendingLimit {
        /// The caller's cap, in bytes.
        limit: u64,
    },

    /// A [`RebaseStage`](crate::rebase::RebaseStage) start window chose an
    /// origin later than a sample it was then asked to rebase.
    #[error("rebase: sample {dts} of track {track} precedes the origin {origin}")]
    #[non_exhaustive]
    RebaseBeforeOrigin {
        /// The track of the sample.
        track: TrackId,
        /// The sample's decode time, in the track's timescale.
        dts: i64,
        /// The origin, in the same track's timescale.
        origin: i64,
    },

    /// A [`SpliceStage`](crate::splice::SpliceStage) held more than its
    /// caller-supplied cap of bytes within one GOP while waiting for the next
    /// sync sample to snap a plan-less splice to.
    #[error("splice: held more than {cap} bytes of one GOP waiting for a sync point")]
    #[non_exhaustive]
    SpliceGopOverflow {
        /// The caller's `max_gop_bytes` cap.
        cap: u64,
    },

    /// A sample fed to
    /// [`ProgressiveMuxStage`](crate::progressive::ProgressiveMuxStage)
    /// disagrees with the [`plan`](isobmff::plan::OwnedPlan) the muxer was
    /// built over.
    #[error(
        "progressive plan mismatch for track {track} sample {index}: {what} {got}, \
         planned {planned}"
    )]
    #[non_exhaustive]
    PlanMismatch {
        /// The track of the mismatched sample.
        track: TrackId,
        /// Its zero-based index in the plan.
        index: u32,
        /// What disagreed (`"size"`, `"sample count"` or `"missing sample"`).
        what: &'static str,
        /// The plan's value.
        planned: u64,
        /// What the muxer was given.
        got: u64,
    },

    /// Progressive (single-file) MP4 output needs a sample plan from a first
    /// pass over the input, so a caller whose input it can only consume once
    /// (a pipe or a socket) cannot produce one; fragmented MP4 writes its
    /// tables per fragment and needs no second pass.
    #[error(
        "progressive MP4 needs a replayable input (two passes); use fragmented MP4 \
         (--format cmaf) for a single-pass input"
    )]
    ProgressiveNeedsReplayableInput,

    /// A byte range supplied to [`Mp4Demux`](crate::mp4_demux::Mp4Demux) did
    /// not match the range it asked for: either the offset differed, or the
    /// supply was longer than requested. Both ranges are named so the caller
    /// can see what it got wrong.
    #[error(
        "supplied range {got_offset}+{got_len} does not match the requested \
         {expected_offset}+{expected_len}"
    )]
    #[non_exhaustive]
    InputRangeMismatch {
        /// Offset the stage asked for.
        expected_offset: u64,
        /// Length the stage asked for.
        expected_len: u64,
        /// Offset the caller supplied.
        got_offset: u64,
        /// Length the caller supplied.
        got_len: u64,
    },

    /// A sample's time does not fit the signed 64-bit timestamp the container
    /// states it in. The sample is refused rather than written wrapped.
    #[error("a sample time of track {track} does not fit the container's timestamp")]
    #[non_exhaustive]
    SampleTimeOutOfRange {
        /// The track the sample belongs to.
        track: TrackId,
    },

    /// A sample's `dts` and `pts` differ by more than `i64`, so the
    /// composition offset cannot be represented.
    #[error("sample timestamps span more than i64")]
    TimestampSpanOverflow,

    /// A sample's composition offset (PTS - DTS) does not fit the signed
    /// 32-bit wire field `trun` declares.
    #[error("sample composition offset {offset} does not fit the 32-bit field")]
    #[non_exhaustive]
    CompositionOffsetRange {
        /// The over-range offset.
        offset: i64,
    },

    /// The zero-width `trun`s (no per-sample fields, so the buffer length cannot
    /// bound their `sample_count`) of one `moof` — or of the run of `moof`s a
    /// demuxer holds before their `mdat` — declare more samples in total than
    /// [`isobmff::Limits::max_zero_width_trun_samples`]
    /// allows. The allowance is aggregate: a 16-byte `trun` may legally declare
    /// 2^20 samples, so a per-`trun` cap would let N such `trun`s allocate
    /// N x 40 MiB.
    #[error(
        "trun sample_count with no per-sample fields exceeds the zero-width trun allowance \
         ({limit}, aggregate per moof)"
    )]
    #[non_exhaustive]
    ZeroWidthTrunBudgetExceeded {
        /// The aggregate allowance (`isobmff::Limits::max_zero_width_trun_samples`).
        limit: usize,
    },

    /// Resolved sample data claims more bytes than the container it is being
    /// read from holds.
    ///
    /// The bound is structural, not a tunable: samples that do not overlap can
    /// never total more than the input length (the allowance is
    /// [`MAX_SAMPLE_BYTES_PER_INPUT_LENGTH`](isobmff::frag_offsets::MAX_SAMPLE_BYTES_PER_INPUT_LENGTH)
    /// times it). A larger total means overlapping `stco`/`stsc` chunks,
    /// overlapping `trun` runs, or several `moof`s each claiming the same
    /// `mdat` — every one of which would have its bytes copied again, turning
    /// a linear input into quadratic memory (audit 20 findings 6 and 13).
    /// Progressive layouts and fragmented demux runs share this allowance, so
    /// the per-`moof` total is not the last word.
    #[error(
        "sample data budget exceeded: resolved sample bytes exceed the {limit}-byte allowance \
         (overlapping chunks, runs or fragments?)"
    )]
    #[non_exhaustive]
    SampleDataBudgetExceeded {
        /// The aggregate allowance for this run, in bytes.
        limit: u64,
    },

    /// A count or size read from the input exceeded a caller-supplied
    /// limit before anything was allocated from it.
    #[error(transparent)]
    LimitExceeded(#[from] broadcast_core::error::LimitExceeded),

    /// A buffered fragment would exceed
    /// [`isobmff::Limits::max_fragment_bytes`], so the writer refused the push
    /// before the buffer grew.
    #[error("fragment exceeds the configured limit of {limit} bytes")]
    #[non_exhaustive]
    FragmentTooLarge {
        /// The cap it exceeded.
        limit: u64,
    },

    /// A [`CodecConfig`](crate::pipeline::CodecConfig) has no ISOBMFF/fMP4
    /// carriage in this crate (e.g. the WebM-native Vorbis codec, which
    /// is carried in the IR for `{WebM} → IR → {WebM}` and inspection only).
    #[error("codec {codec} has no ISOBMFF/fMP4 carriage in this crate")]
    #[non_exhaustive]
    UnsupportedCodec {
        /// The codec name (e.g. `"Vorbis"`).
        codec: &'static str,
    },

    /// One program's set of elementary streams does not fit the PES
    /// `stream_id` families (ISO/IEC 13818-1 Table 2-22).
    ///
    /// The video family is `0xE0..=0xEF` and the audio family `0xC0..=0xDF`, so
    /// at most 16 video and 32 audio elementary streams can be numbered in one
    /// program. A 17th video stream would take `0xF0` (`ECM_stream`) and a 33rd
    /// audio stream `0xE0` — inside the video range — so the muxer refuses
    /// rather than mislabelling the stream (`TsMuxStage` output, audit r05-W22).
    #[error("too many {family} elementary streams: {max} is the stream_id family limit")]
    #[non_exhaustive]
    TooManyElementaryStreams {
        /// The `stream_id` family that overflowed (`"video"` or `"audio"`).
        family: &'static str,
        /// The family's size (16 video, 32 audio).
        max: u8,
    },

    /// A CENC protection scheme ([`CencScheme`](broadcast_core::cenc::CencScheme))
    /// this crate has no cipher implementation for was handed to the encrypt
    /// or decrypt path.
    ///
    /// `CencScheme` is `#[non_exhaustive]` and defined in `broadcast-core`, so
    /// a scheme added later, or a scheme in a form this crate has no evidence
    /// for (`cens` or `cbc1` over a multi-key group), can reach a
    /// cipher-dispatch site here. Those sites reject rather than fall back to a
    /// different cipher:
    /// guessing would silently produce garbage plaintext (decrypt) or
    /// content protected under a scheme the manifest does not advertise
    /// (encrypt).
    #[error("CENC scheme '{scheme}' has no cipher implementation in this crate")]
    #[non_exhaustive]
    UnsupportedCencScheme {
        /// The scheme that could not be applied.
        scheme: broadcast_core::cenc::CencScheme,
    },

    /// The decrypt or encrypt path was handed a track protected under a scheme
    /// this workspace does not name ([`TrackSpec::unrecognised_protection`](crate::TrackSpec)).
    /// Repackaging such a track is untouched; only a pass that must read or
    /// write its ciphertext refuses.
    #[error(
        "cenc: track {track}: protection scheme '{}' is not one this crate decrypts or applies",
        scheme_type.escape_ascii()
    )]
    #[non_exhaustive]
    UnrecognisedProtectionScheme {
        /// The track that carries the protection.
        track: broadcast_core::ids::TrackId,
        /// The `schm.scheme_type` four-CC.
        scheme_type: [u8; broadcast_core::wire::FOURCC_LEN],
    },

    /// An [`IvGen::Explicit`](crate::cenc_encrypt::IvGen::Explicit) list has
    /// no IV left for this sample.
    #[error("cenc: track {track}: {message}")]
    #[non_exhaustive]
    CencIvList {
        /// The track whose sample needed an IV.
        track: TrackId,
        /// What went wrong with the list.
        message: &'static str,
    },

    /// A sample's CENC auxiliary information does not match its track's
    /// `tenc` per-sample IV size, so decrypting it would use the wrong IV.
    #[error("cenc: track {track}: sample IV is {sample} bytes but tenc states {tenc}")]
    #[non_exhaustive]
    CencIvSizeMismatch {
        /// The track whose sample disagrees.
        track: TrackId,
        /// `tenc.default_per_sample_iv_size`.
        tenc: u8,
        /// The sample's own IV length.
        sample: usize,
    },

    /// A sample of a protected track carries no CENC auxiliary information.
    #[error("cenc: track {track}: a protected sample carries no auxiliary information")]
    #[non_exhaustive]
    CencMissingSampleProtection {
        /// The track whose sample is missing its IV.
        track: TrackId,
    },

    /// A multi-key sample's key index width was not settled by its `senc`'s size,
    /// so its IVs were read by guess and the sample is not decrypted.
    #[error(
        "cenc: track {track}: a multi-key sample's key index width is unsettled, so it is not decrypted"
    )]
    #[non_exhaustive]
    CencKeyIndexWidthUnsettled {
        /// The track whose sample was refused.
        track: TrackId,
    },

    /// A sample of a cleartext track carries CENC auxiliary information.
    #[error("cenc: track {track}: a cleartext track's sample carries auxiliary information")]
    #[non_exhaustive]
    CencUnexpectedSampleProtection {
        /// The track whose sample carries unexpected protection.
        track: TrackId,
    },

    /// A sample names a key identifier the caller's key set does not hold.
    /// Nothing is emitted for it: the track was announced as decrypted, so
    /// passing the sample on would present ciphertext as clear.
    #[error("cenc: track {track}: no content key for key id {kid:02x?}")]
    #[non_exhaustive]
    CencKeyNotFound {
        /// The track whose sample names the key.
        track: TrackId,
        /// The key identifier no key was supplied for.
        kid: [u8; isobmff::cenc::KEY_LEN],
    },

    /// A sample of a key-rotating track (it names a `seig` group) reached a
    /// stage that cannot state that key per sample, so the output would carry
    /// the wrong protection signalling.
    #[error("cenc: track {track}: {stage} cannot carry a sample's seig key group")]
    #[non_exhaustive]
    KeyRotationNotCarried {
        /// The track whose sample names a `seig` group.
        track: TrackId,
        /// The stage that refused it.
        stage: &'static str,
    },

    /// A muxer whose container has no carriage for common encryption was handed
    /// a protected track or sample. Writing it would label ciphertext as clear
    /// media, so nothing is written: decrypt the track first
    /// ([`CencDecryptStage`](crate::cenc_decrypt::CencDecryptStage)) or choose a
    /// CMAF-based output.
    #[error(
        "{output}: track {track} is protected and this output has no carriage for common encryption"
    )]
    #[non_exhaustive]
    ProtectionNotCarried {
        /// The protected track.
        track: TrackId,
        /// The output that refused it.
        output: &'static str,
    },

    /// A [`CodecConfig`](crate::pipeline::CodecConfig) has no Matroska CodecID
    /// mapping in [`MkvMuxStage`](crate::mkv_mux::MkvMuxStage) (e.g. `Vvc`/`Flac`/`Ac4`/
    /// `MpegH`/`Mpeg2Video`/`MpegAudio`/`Dts`/`Subtitle`/`Data` — see that
    /// module's docs for the mapped set). Distinct from [`Error::UnsupportedCodec`]
    /// (that variant's message names the ISOBMFF/fMP4 carriage this variant is
    /// not about).
    #[error("codec {codec} has no Matroska CodecID mapping in this crate")]
    #[non_exhaustive]
    UnsupportedMkvCodec {
        /// The codec name (e.g. `"VVC"`, `"FLAC"`, `"Subtitle"`).
        codec: &'static str,
    },

    /// A track's codec has no Smooth Streaming description: the manifest
    /// carries H.264 video, AAC-LC audio and ISOBMFF `stpp`/`wvtt` subtitles
    /// only (MS-SSTR §2.2.2.5).
    #[error(
        "codec {codec} has no Smooth Streaming carriage in this crate (only H.264, AAC-LC and stpp/wvtt subtitles)"
    )]
    #[non_exhaustive]
    UnsupportedSmoothCodec {
        /// The codec name (e.g. `"HEVC"`, `"AC-3"`).
        codec: &'static str,
    },

    /// A [`TsMuxStage`](crate::TsMuxStage) was given tracks of which none has a
    /// transport-stream carriage this crate implements. `codec` names the first
    /// refused track's codec and `reason` why no carriage exists for it (an
    /// unpublished draft is not implemented; VP9 has no defined carriage).
    #[error("codec {codec} cannot be carried in an MPEG-2 transport stream: {reason}")]
    #[non_exhaustive]
    UnsupportedTsCodec {
        /// The codec name, as [`CodecConfig::name`](crate::pipeline::CodecConfig::name) renders it.
        codec: &'static str,
        /// Why the transport-stream carriage is not implemented.
        reason: &'static str,
    },

    /// The MPEG-1/2 Program Stream framing could not be parsed
    /// ([`StreamingPsDemux`](crate::StreamingPsDemux) input — ISO/IEC 13818-1 §2.5, via `mpeg_ps`).
    #[cfg(feature = "ps")]
    #[error("program stream: {0}")]
    Ps(#[from] mpeg_ps::Error),

    /// The EBML/Matroska layer below this crate rejected the input
    /// ([`broadcast_matroska`], RFC 8794 §4-§6 / RFC 9559 §5-§12).
    #[cfg(feature = "matroska")]
    #[error("matroska: {0}")]
    Matroska(#[from] broadcast_matroska::Error),

    /// An `emsg` (Event Message Box, ISO/IEC 23009-1 §5.10.3.3) could not be
    /// serialized (e.g. the box would exceed the 4-byte `size` field range).
    #[error("emsg serialize: {0}")]
    EmsgSerialize(isobmff::Error),

    /// A demuxed ISOBMFF sample entry (`stsd` entry, ISO/IEC 14496-12:2026
    /// §8.5.2) describes a codec this crate has no
    /// [`CodecConfig`](crate::pipeline::CodecConfig) reconstruction for —
    /// e.g. a proprietary or as-yet-unimplemented FourCC
    /// ([`Mp4Demux`](crate::mp4_demux::Mp4Demux), media plane step 2d). Once a
    /// genuine gap (not merely undecoded metadata: `stpp`/`wvtt`/`ac-4` all
    /// reconstruct), the track is rejected rather than silently dropped, so
    /// the caller learns *which* sample entry it was.
    #[error("sample entry '{fourcc}' has no CodecConfig reconstruction in this crate")]
    #[non_exhaustive]
    UnsupportedSampleEntry {
        /// The rejected sample entry's four-CC, decoded lossily as text (a
        /// FourCC is nominally ASCII but not guaranteed for an unrecognised
        /// box).
        fourcc: String,
    },

    /// A muxer was given a [`CodecConfig::Data`](crate::pipeline::CodecConfig::Data)
    /// track whose [`DataIdentity`](crate::pipeline::DataIdentity) belongs to
    /// another container family: a TS muxer places only a
    /// [`DataIdentity::Ts`](crate::pipeline::DataIdentity::Ts), an fMP4/CMAF
    /// muxer only a [`DataIdentity::Mp4`](crate::pipeline::DataIdentity::Mp4),
    /// and a Matroska muxer only a
    /// [`DataIdentity::Matroska`](crate::pipeline::DataIdentity::Matroska).
    /// Names the offending track and both families, so the caller can either
    /// map it with [`DataIdentityMap`](crate::DataIdentityMap) or pre-filter it
    /// out rather than have it silently vanish from the output.
    #[error("track {track}: data identity {have} cannot be carried by a {want} muxer")]
    #[non_exhaustive]
    DataIdentityMismatch {
        /// The offending track's [`TrackSpec::track_id`](crate::pipeline::TrackSpec::track_id).
        track: TrackId,
        /// The container family the track's identity belongs to.
        have: &'static str,
        /// The container family the muxer emits.
        want: &'static str,
    },

    /// A fMP4/CMAF mux entry point (see [`Error::DataIdentityMismatch`] for the
    /// full list) was given a
    /// [`CodecConfig::Subtitle`](crate::pipeline::CodecConfig::Subtitle)
    /// track with no ISOBMFF sample entry (`sample_entry: None`, a subtitle
    /// stream that did not come from an ISOBMFF file, such as DVB or teletext
    /// from TS). A track demuxed from ISOBMFF carries its whole `stpp`/`wvtt`
    /// entry and re-muxes; this one has none to re-emit. Names the offending
    /// track so the caller can pre-filter it out rather than have the whole
    /// package call fail opaquely.
    #[error(
        "cannot CMAF-mux track {track_id} (subtitle format {format}): \
         the subtitle track carries no ISOBMFF sample entry to re-emit"
    )]
    #[non_exhaustive]
    UnmuxableSubtitleTrack {
        /// The offending track's [`TrackSpec::track_id`](crate::pipeline::TrackSpec::track_id).
        track_id: TrackId,
        /// The subtitle wire format the track carries.
        format: crate::pipeline::SubtitleFormat,
    },

    /// A streaming reassembly buffer (e.g.
    /// [`rtp_stream`](crate::rtp_stream)'s per-track access-unit buffer)
    /// grew past its configured cap while waiting for a completion signal
    /// that never arrived (a dropped final FU-A fragment, a marker bit that
    /// never comes, or any other malformed/hostile input) — issue #663 P5.2,
    /// audit-ingest #4. The partial data was dropped rather than grown
    /// without bound; the buffer's owner has already reset its internal
    /// state, so the caller may simply continue feeding new input (it will
    /// resync at the next natural boundary) or treat this as a recoverable
    /// per-connection error, at its discretion.
    #[error("{what} buffer exceeded its {cap}-byte cap and was dropped")]
    #[non_exhaustive]
    BufferCapExceeded {
        /// Human-readable name of the buffer that overflowed.
        what: &'static str,
        /// The configured cap, in bytes.
        cap: usize,
    },

    /// The PES layer (`mpeg-pes`) refused a packet this crate asked it to
    /// write (ISO/IEC 13818-1 §2.4.3.7) — e.g. a 33-bit PTS/DTS value outside
    /// the field.
    #[error(transparent)]
    PesHeader(#[from] mpeg_pes::Error),

    /// A length or count did not fit the wire field it is written to (#1129):
    /// a serializer that narrowed a `usize` with `as u8`/`as u16`/`as u32` (or
    /// masked it) would have silently wrapped and emitted a misframed box or
    /// section; this is returned instead.
    #[error(transparent)]
    FieldOverflow(#[from] broadcast_core::error::FieldOverflow),

    /// The input needs a feature this crate does not implement yet.
    ///
    /// Distinct from [`Error::UnsupportedCodec`]/[`Error::UnsupportedCencScheme`]
    /// (which name a specific codec/scheme this crate has no handling for at
    /// all): this variant is for a *partially* supported wire feature where
    /// silently ignoring the unimplemented part would produce a plausible but
    /// wrong result rather than an obvious failure. E.g. CENC 'seig' sample-group
    /// key rotation (Common Encryption (de facto)/Annex A: per-sample-group KID
    /// override via `sgpd`/`sbgp`) — decrypting such content with only the
    /// track's default `tenc.default_KID` produces garbage for every sample
    /// whose group overrides the key, with no structural signal that anything
    /// went wrong (issue #990).
    #[error("unsupported feature: {0}")]
    UnsupportedFeature(&'static str),

    /// A CPIX content key could not be decrypted.
    #[cfg(feature = "cpix")]
    #[error("cpix: content key decryption failed: {source}")]
    #[non_exhaustive]
    CpixDecryptionFailed {
        /// The typed `broadcast_cpix` crypto error, kept as `#[source]`.
        #[source]
        source: CpixCryptoSource,
    },

    /// A decrypted CPIX content key was not 16 bytes.
    #[cfg(feature = "cpix")]
    #[error("cpix: content key must be 16 bytes, got {len}")]
    #[non_exhaustive]
    CpixKeyLength {
        /// The actual key length in bytes.
        len: usize,
    },

    /// A CPIX `pssh` box could not be parsed as an ISOBMFF box.
    #[cfg(feature = "cpix")]
    #[error("cpix: malformed pssh box")]
    CpixPssh,

    /// CPIX usage rules matched more than one different content key.
    #[cfg(feature = "cpix")]
    #[error(
        "cpix: track {track} matches conflicting KIDs {first:?} and {conflicting:?} (§5.2.13.1)"
    )]
    #[non_exhaustive]
    CpixAmbiguousKey {
        /// Zero-based index of the track whose rule set is ambiguous.
        track: usize,
        /// First conflicting KID in document order.
        first: [u8; isobmff::cenc::KEY_LEN],
        /// Different KID matched by another rule.
        conflicting: [u8; isobmff::cenc::KEY_LEN],
    },

    /// No CPIX usage rule matched a track.
    #[cfg(feature = "cpix")]
    #[error("cpix: no content key for track {track}")]
    #[non_exhaustive]
    CpixNoKeyForTrack {
        /// Zero-based index of the track whose rule set matched no key.
        track: usize,
    },

    /// A CPIX usage rule needs key periods, which CENC stages cannot carry.
    #[cfg(feature = "cpix")]
    #[error("cpix: key-period usage rules cannot be carried by CENC stages")]
    CpixKeyRotationNotCarried,

    /// An HLS attribute value (`URI`/`KEYFORMAT`/`KEYFORMATVERSIONS`, e.g. a
    /// key-server URL) could not be represented as an RFC 8216 §4.2
    /// quoted-string (contains `"`, CR or LF) — issue #1140 / audit
    /// r05-W10: such a value assembled from request data previously went
    /// straight into a playlist tag unvalidated, an
    /// attribute-list-injection vector.
    #[cfg(feature = "hls")]
    #[error(transparent)]
    HlsAttrValue(#[from] broadcast_hls::Error),

    /// A trick-mode `AdaptationSet` (DASH-IF IOP §3.2.9) references a main
    /// `AdaptationSet@id` that is not present in the rendered MPD Period
    /// (ISO/IEC 23009-1:2026 Table 6 — `@id` is an unsigned
    /// integer unique within the Period).
    #[error(
        "trick-mode AdaptationSet {trick_adaptation_set_id} references \
         unknown main AdaptationSet {main_adaptation_set_id}"
    )]
    #[non_exhaustive]
    TrickModeMainAdaptationSetNotFound {
        /// The `@id` of the trick-mode `AdaptationSet`.
        trick_adaptation_set_id: u32,
        /// The `main_adaptation_set_id` supplied by the caller.
        main_adaptation_set_id: u32,
    },
}
/// A cloneable, typed source for [`Error::CpixDecryptionFailed`].
///
/// It keeps the real [`broadcast_cpix::Error`] available through
/// [`std::error::Error::source`] and its `Debug` representation; no failure
/// detail is flattened into a `String` error variant. Equality compares the
/// typed cause's Display text because `broadcast_cpix::Error` itself is not
/// `PartialEq`.
#[cfg(feature = "cpix")]
#[derive(Debug)]
pub struct CpixCryptoSource(alloc::sync::Arc<broadcast_cpix::Error>);

#[cfg(feature = "cpix")]
impl CpixCryptoSource {
    pub(crate) fn new(err: broadcast_cpix::Error) -> Self {
        Self(alloc::sync::Arc::new(err))
    }

    /// The wrapped CPIX crypto error.
    #[must_use]
    pub fn as_cpix_error(&self) -> &broadcast_cpix::Error {
        &self.0
    }
}

#[cfg(feature = "cpix")]
impl Clone for CpixCryptoSource {
    fn clone(&self) -> Self {
        Self(alloc::sync::Arc::clone(&self.0))
    }
}

#[cfg(feature = "cpix")]
impl core::fmt::Display for CpixCryptoSource {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(feature = "cpix")]
impl PartialEq for CpixCryptoSource {
    fn eq(&self, other: &Self) -> bool {
        alloc::string::ToString::to_string(&self.0) == alloc::string::ToString::to_string(&other.0)
    }
}

#[cfg(feature = "cpix")]
impl Eq for CpixCryptoSource {}

#[cfg(feature = "cpix")]
impl std::error::Error for CpixCryptoSource {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        std::error::Error::source(self.0.as_ref())
    }
}

/// One track the Matroska demuxer dropped, with the reason it can never be
/// announced. Carried by [`Error::NoMatroskaPlayableTrack`].
#[derive(Debug, PartialEq, Clone)]
#[non_exhaustive]
pub struct AbandonedTrack {
    /// The track the demuxer had reserved for the dropped `TrackEntry`.
    pub track_id: TrackId,
    /// Why the track was dropped.
    pub reason: AbandonReason,
    /// The wire cause when the reason is a configuration failure.
    pub cause: Option<WireError>,
}

// The codec bitstream layer below this crate has its own error type. Its
// variants with a direct counterpart are mapped onto this crate's existing
// ones, so a caller that matches `BufferTooShort`/`InvalidValue` keeps its
// meaning; an error this crate has no counterpart for stays wrapped.
impl Error {
    /// Builds [`Self::RepackageWindowHoldExceeded`].
    #[must_use]
    pub fn repackage_window_hold_exceeded(limit: u64) -> Self {
        Self::RepackageWindowHoldExceeded { limit }
    }

    /// Builds [`Self::LargesizeBufferTooShort`].
    #[must_use]
    pub fn largesize_buffer_too_short(need: usize, have: usize) -> Self {
        Self::LargesizeBufferTooShort { need, have }
    }

    /// Builds [`Self::TrickModeMainAdaptationSetNotFound`].
    #[must_use]
    pub fn trick_mode_main_adaptation_set_not_found(
        trick_adaptation_set_id: u32,
        main_adaptation_set_id: u32,
    ) -> Self {
        Self::TrickModeMainAdaptationSetNotFound {
            trick_adaptation_set_id,
            main_adaptation_set_id,
        }
    }

    /// Builds [`Self::InvalidConfig`].
    #[must_use]
    pub const fn invalid_config(field: &'static str, rule: &'static str) -> Self {
        Self::InvalidConfig { field, rule }
    }

    /// Builds [`Self::UnexpectedBox`].
    #[must_use]
    pub fn unexpected_box(expected: &'static str) -> Self {
        Self::UnexpectedBox { expected }
    }

    /// Builds [`Self::BoxSizeUnderflow`].
    #[must_use]
    pub fn box_size_underflow(size: u64, header_size: usize) -> Self {
        Self::BoxSizeUnderflow { size, header_size }
    }
}

impl From<broadcast_bitstream::Error> for Error {
    fn from(e: broadcast_bitstream::Error) -> Self {
        use broadcast_bitstream::Error as B;
        match e {
            B::BufferTooShort(v) => Error::BufferTooShort(v),
            B::InvalidValue(v) => Error::InvalidValue(v),
            B::FieldOverflow(v) => Error::FieldOverflow(v),
            B::InvalidInput(s) => Error::InvalidInput(s),
            other => Error::Bitstream(other),
        }
    }
}

// The ISO BMFF box layer below this crate has its own error type. Map it
// variant-for-variant onto this crate's existing variants (never a single
// wrapper), so every `Error::X` match in this crate, `media-plane` and
// `dash-runtime` keeps its meaning and its message. The box layer's
// `UnsupportedVersion` and `emsg` variants arrive only through the `emsg`
// parser today, which this crate has always surfaced as `EmsgSerialize`.
impl From<isobmff::Error> for Error {
    fn from(e: isobmff::Error) -> Self {
        use isobmff::Error as I;
        match e {
            I::BufferTooShort(v) => Error::BufferTooShort(v),
            I::LargesizeBufferTooShort { need, have, .. } => {
                Error::LargesizeBufferTooShort { need, have }
            }
            I::UuidBufferTooShort { need, have, .. } => Error::UuidBufferTooShort { need, have },
            I::BoxSizeUnderflow {
                size, header_size, ..
            } => Error::BoxSizeUnderflow { size, header_size },
            I::OutputBufferTooSmall(v) => Error::OutputBufferTooSmall(v),
            I::InvalidValue(v) => Error::InvalidValue(v),
            I::InvalidField(v) => Error::InvalidField(v),
            I::UnexpectedBox { expected, .. } => Error::UnexpectedBox { expected },
            I::InvalidInput(s) => Error::InvalidInput(s),
            I::ZeroWidthTrunBudgetExceeded { limit, .. } => {
                Error::ZeroWidthTrunBudgetExceeded { limit }
            }
            I::SampleDataBudgetExceeded { limit, .. } => Error::SampleDataBudgetExceeded { limit },
            I::LimitExceeded(exceeded) => Error::LimitExceeded(exceeded),
            I::FragmentTooLarge { limit, .. } => Error::FragmentTooLarge { limit },
            I::MoovAfterMdatForwardOnly => {
                Error::UnsupportedFeature("moov after mdat over a forward-only source")
            }
            I::SupplyMismatch { .. } => {
                Error::InvalidInput("reader supply does not match its outstanding need")
            }
            I::NoIndex { .. } => Error::UnsupportedFeature("no random-access index to seek on"),
            I::FieldOverflow(v) => Error::FieldOverflow(v),
            I::UnsupportedFeature(s) => Error::UnsupportedFeature(s),
            I::UnsupportedVersion(v) => Error::EmsgSerialize(I::UnsupportedVersion(v)),
            I::NotEmsg { found, .. } => Error::EmsgSerialize(I::not_emsg(found)),
            I::InvalidSize { size, reason, .. } => {
                Error::EmsgSerialize(I::invalid_size(size, reason))
            }
            I::InvalidString { field, reason, .. } => {
                Error::EmsgSerialize(I::invalid_string(field, reason))
            }
            I::LayoutMismatch { .. } => Error::InvalidInput(
                "a recorded fragment layout disagrees with the samples it describes",
            ),
            I::PlanMismatch { .. } => Error::InvalidInput("planned sample size mismatch"),
            I::ReorderBufferFull { cap, .. } => Error::LimitExceeded(
                broadcast_core::error::LimitExceeded::new("reordered bytes", cap, cap),
            ),
            I::PlanIncomplete { .. } => Error::InvalidInput("planned sample missing"),
            I::NoPlan { .. } => Error::InvalidInput("no plan entry"),
            I::PropertyIndexOutOfRange { .. } => {
                Error::InvalidInput("item property index past the property container")
            }
            I::ReferenceCycle { .. } => Error::InvalidInput("derived image item reference cycle"),
            I::ExtentOutOfRange { .. } => Error::InvalidInput("item extent outside the file"),
            I::DataReferenceUnsupported { .. } => {
                Error::UnsupportedFeature("item data in another file")
            }
            I::Damage(stop) => Error::Damage(stop),
            _ => Error::UnsupportedFeature("unrecognised ISO BMFF box error"),
        }
    }
}
