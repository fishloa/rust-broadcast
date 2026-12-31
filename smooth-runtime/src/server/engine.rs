//! [`SmoothOrigin`]: the live Manifest and fragment resolution over a `Trunk`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use broadcast_core::stage::Instant;
use broadcast_smooth::FIRST_STREAM_ORDINAL;
use broadcast_smooth::{C, QualityLevel, SmoothManifest, StreamIndex, StreamType};
use bytes::Bytes;
use media_plane::Trunk;
use media_plane::egress::{AwaitPolicy, CachePolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use transmux::{
    Sample, SmoothCodec, SmoothPackager, SmoothStreamType, TrackSpec, resolve_codec,
    to_smooth_ticks,
};

use crate::demux::{SegmentDemux, Track};

/// The prefix of this origin's fragment-URL template and of every fragment
/// request path: the `QualityLevels(N)` segment of MS-SSTR §2.2.3.
pub const QUALITY_LEVELS_PREFIX: &str = "QualityLevels(";

/// The segment of a fragment URL carrying its start time: `Fragments(N={start time})`
/// (MS-SSTR §2.2.3).
pub const FRAGMENTS_SEGMENT: &str = "Fragments(";

/// Trailing path segments of the fragment-URL template: `QualityLevels(N)` and
/// `Fragments(KIND=START)` (MS-SSTR §2.2.3).
const TEMPLATE_PATH_SEGMENT_COUNT: usize = 2;

/// `StreamIndex@Subtype` for a text stream: `SUBT`, "Subtitles that are used for
/// foreign-language audio" (MS-SSTR §2.2.2.3). The IR does not say whether a
/// track is a caption service for the deaf (`CAPT`), so the subtitle category is
/// used.
pub const SUBTYPE_SUBT: &str = "SUBT";

/// `QualityLevel@AudioTag` for raw AAC (MS-SSTR §2.2.2.5).
const AUDIO_TAG_AAC: u32 = 255;
/// `QualityLevel@BitsPerSample` advertised for AAC audio.
const AAC_BITS_PER_SAMPLE: u16 = 16;
/// The quality-level count every stream this origin emits advertises: one
/// `QualityLevel` per track, whose fragments are served at that one rate.
const STREAM_QUALITY_LEVELS: u32 = 1;
/// `SmoothStreamingMedia@LookAheadFragmentCount`: this origin publishes a
/// fragment only once its segment has closed, so it never runs ahead of the
/// manifest it advertises.
const LOOK_AHEAD_FRAGMENT_COUNT: u32 = 0;
/// Bits per sample of the PCM the audio `Bitrate` estimate is computed from.
const ESTIMATE_BITS_PER_SAMPLE: u64 = 16;

/// How the advertised `QualityLevel@Bitrate` is estimated, all the caller's:
/// the live window carries no per-track byte count at manifest-render time, so
/// the origin advertises a clamped per-codec estimate and uses the stated
/// default geometry or audio format when the codec carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitrateEstimate {
    /// Bits per second floor of the advertised `Bitrate` for an audio track.
    pub min_audio_bps: u64,
    /// Bits per second ceiling of the advertised `Bitrate` for an audio track.
    pub max_audio_bps: u64,
    /// Bits per second floor of the advertised `Bitrate` for a video track.
    pub min_video_bps: u64,
    /// Bits per second ceiling of the advertised `Bitrate` for a video track.
    pub max_video_bps: u64,
    /// Bits per coded pixel per second in the video estimate.
    pub video_bits_per_pixel: u64,
    /// Width assumed for the video estimate when the codec carries none.
    pub default_video_width: u32,
    /// Height assumed for the video estimate when the codec carries none.
    pub default_video_height: u32,
    /// Sampling rate assumed for the audio estimate when the codec carries none.
    pub default_sampling_rate: u32,
    /// Channel count assumed for the audio estimate when the codec carries none.
    pub default_channels: u16,
}

/// What identifies one advertised stream: its media kind and the 1-based
/// ordinal of that kind, `(kind, ordinal)`, exactly the pair the manifest's
/// `StreamIndex@Name`/`@Url` and the request grammar name. Two tracks of one
/// kind are therefore distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamKey {
    /// The `StreamIndex@Type` kind.
    pub kind: SmoothStreamType,
    /// 1-based position among the streams of `kind`.
    pub ordinal: u32,
}

impl StreamKey {
    /// The `StreamIndex@Name` this key is advertised under: the bare `Type` for
    /// the first stream of a kind, `TYPE_N` for the rest (MS-SSTR §2.2.2.3).
    pub fn name(&self) -> String {
        broadcast_smooth::stream_name(manifest_stream_type(self.kind), self.ordinal as usize)
    }

    /// The `StreamIndex@Url` fragment-URL template whose `Fragments(N=...)`
    /// token carries this key's [`Self::name`], so each stream of a kind is
    /// addressed distinctly.
    pub fn url_template(&self) -> String {
        broadcast_smooth::FragmentUrlPattern::for_stream(
            manifest_stream_type(self.kind),
            self.ordinal as usize,
        )
        .to_string()
    }
}

/// One fragment a manifest advertises: its stream, absolute start time and
/// duration in [`SMOOTH_TIMESCALE`](broadcast_smooth::SMOOTH_TIMESCALE) ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FragmentLocation {
    /// The stream the fragment belongs to.
    pub stream: StreamKey,
    /// `c@t` — the fragment's absolute start time on its stream's timeline.
    pub start: u64,
    /// `c@d` — the fragment's duration.
    pub duration: u64,
}

/// What a caller asks a [`SmoothOrigin`] for: the client Manifest, or one
/// fragment of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SmoothRequest {
    /// `GET .../Manifest` — the live client Manifest.
    Manifest,
    /// `GET ...  /QualityLevels(BITRATE)/Fragments(KIND=START)`.
    Fragment {
        /// Which advertised stream (by name) the request names.
        stream: StreamKey,
        /// The `QualityLevel@Bitrate` the request's `QualityLevels(N)` carries.
        bitrate: u64,
        /// The requested `c@t`, in [`SMOOTH_TIMESCALE`](broadcast_smooth::SMOOTH_TIMESCALE)
        /// ticks.
        start: u64,
    },
}

/// The body of a [`SmoothOrigin`] answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SmoothBody {
    /// The client Manifest document.
    Manifest(String),
    /// One fragment's `styp`+`moof`(+`tfxd`)+`mdat` bytes.
    Fragment(Bytes),
}

/// Why a [`SmoothOrigin`] cannot describe the trunk's media.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SmoothOriginError {
    /// A track's codec has no MS-SSTR representation (HEVC, Opus, a DVB
    /// subtitle, …).
    #[error("track {track} has no Smooth Streaming codec representation")]
    #[non_exhaustive]
    UnrepresentableCodec {
        /// The track's id.
        track: u32,
    },
    /// A track's codec is representable in principle but unusable in fact (an
    /// AAC track whose `esds` carries no DecoderSpecificInfo, an AVC track
    /// whose SPS does not decode) — the packager's own error, rendered.
    #[error("track {track} cannot be described: {reason}")]
    #[non_exhaustive]
    Codec {
        /// The track's id.
        track: u32,
        /// The codec resolver's error, rendered.
        reason: String,
    },
    /// The manifest model's writer refused the assembled document.
    #[error("manifest could not be rendered: {reason}")]
    #[non_exhaustive]
    Manifest {
        /// The writer's error, rendered.
        reason: String,
    },
}

/// One advertised stream's chunk timeline: per segment, the fragment's absolute
/// start and duration on the track's own timeline.
#[derive(Debug, Clone)]
struct ChunkTiming {
    sequence: SegmentSeq,
    start: u64,
    duration: u64,
}

/// One resolved track: its manifest codec parameters and chunk timeline.
#[derive(Debug, Clone)]
struct StreamPlan {
    key: StreamKey,
    codec: SmoothCodec,
    interleaved_ordinal: u32,
    chunks: Vec<ChunkTiming>,
    bitrate: u64,
}

/// An assembled manifest plus the query a [`SmoothRequest::Fragment`] needs.
#[derive(Debug, Clone)]
struct Plan {
    manifest: String,
    streams: Vec<StreamPlan>,
}

impl Plan {
    /// The manifest model `broadcast-smooth` serializes.
    fn manifest(&self) -> SmoothManifest {
        let duration = self
            .streams
            .iter()
            .filter_map(|stream| stream.chunks.last())
            .map(|chunk| chunk.start.saturating_add(chunk.duration))
            .max()
            .unwrap_or(0);
        let streams = self.streams.iter().map(stream_index).collect();
        SmoothManifest::new(streams)
            .with_duration(duration)
            .live(duration, LOOK_AHEAD_FRAGMENT_COUNT)
    }

    /// The chunk of `stream` starting at `start`, or `None` when the window
    /// holds no chunk of that stream starting there (a fragment older than the
    /// window's first chunk, or later than its last one).
    fn chunk(&self, stream: StreamKey, start: u64) -> Option<(StreamPlan, ChunkTiming)> {
        let plan = self.streams.iter().find(|plan| plan.key == stream)?;
        if !window_holds(plan, start) {
            return None;
        }
        let chunk = plan.chunks.iter().find(|chunk| chunk.start == start)?;
        Some((plan.clone(), chunk.clone()))
    }
}

/// `true` when `start` falls inside the window `plan` describes: at or after
/// its first chunk and before the end of its last one, each bound computed
/// with checked arithmetic so no comparison can wrap.
///
/// A start outside that span is a fragment the window does not hold — an
/// older form of "this byte range is gone", the same answer an evicted HLS
/// segment gets — never a fragment assembled from a neighbouring chunk.
fn window_holds(plan: &StreamPlan, start: u64) -> bool {
    let (Some(first), Some(last)) = (plan.chunks.first(), plan.chunks.last()) else {
        return false;
    };
    let Some(end) = last.start.checked_add(last.duration) else {
        return start >= first.start;
    };
    start >= first.start && start < end
}

/// The `StreamIndex` element for one resolved track: its `Name`/`Url` from the
/// stream key (so two streams of one kind stay distinct), the one `QualityLevel`
/// its fragments are served at, and one `c` per chunk.
fn stream_index(stream: &StreamPlan) -> StreamIndex {
    let codec = &stream.codec;
    let mut level = QualityLevel::new(
        codec.fourcc,
        stream.bitrate,
        codec.codec_private_data.clone(),
    );
    if let (Some(width), Some(height)) = (codec.width, codec.height) {
        level = level.with_size(width, height);
    }
    if codec.stream_type == SmoothStreamType::Audio
        && let (Some(rate), Some(channels)) = (codec.sampling_rate, codec.channels)
    {
        level = level.with_audio(rate, channels, AAC_BITS_PER_SAMPLE, 0, AUDIO_TAG_AAC);
    }
    level = level.without_packet_size();

    let chunks = stream
        .chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let ordinal = u32::try_from(i).unwrap_or(u32::MAX);
            C::new(chunk.duration).numbered(ordinal).at(chunk.start)
        })
        .collect();
    let count = u32::try_from(stream.chunks.len()).unwrap_or(u32::MAX);
    let mut index = StreamIndex::new(
        manifest_stream_type(stream.codec.stream_type),
        stream.key.url_template(),
        vec![level],
    )
    .with_counts(count, STREAM_QUALITY_LEVELS)
    .with_chunks(chunks);
    if stream.codec.stream_type == SmoothStreamType::Text {
        index = index.with_subtype(SUBTYPE_SUBT);
    }
    if stream.key.ordinal as usize > FIRST_STREAM_ORDINAL {
        index = index.with_name(stream.key.name());
    }
    index
}

/// The `StreamIndex@Type` token for a stream kind.
fn manifest_stream_type(kind: SmoothStreamType) -> StreamType {
    match kind {
        SmoothStreamType::Video => StreamType::Video,
        SmoothStreamType::Audio => StreamType::Audio,
        _ => StreamType::Text,
    }
}

impl BitrateEstimate {
    /// The `QualityLevel@Bitrate` advertised for `codec`: a per-codec
    /// estimate (Smooth's `Bitrate` is advisory ABR metadata that the
    /// fragment URLs carry back).
    fn advertised(&self, codec: &SmoothCodec) -> u64 {
        match codec.stream_type {
            SmoothStreamType::Audio => {
                let rate = u64::from(codec.sampling_rate.unwrap_or(self.default_sampling_rate));
                let channels = u64::from(codec.channels.unwrap_or(self.default_channels));
                rate.saturating_mul(channels)
                    .saturating_mul(ESTIMATE_BITS_PER_SAMPLE)
                    .clamp(self.min_audio_bps, self.max_audio_bps)
            }
            SmoothStreamType::Video => {
                let width = u64::from(codec.width.unwrap_or(self.default_video_width));
                let height = u64::from(codec.height.unwrap_or(self.default_video_height));
                width
                    .saturating_mul(height)
                    .saturating_mul(self.video_bits_per_pixel)
                    .clamp(self.min_video_bps, self.max_video_bps)
            }
            _ => self.min_audio_bps,
        }
    }
}

/// The segments the origin should describe, given the `Trunk` it reads.
///
/// A `Trunk` holds the media; which *published* segments a program presents
/// is the host's own bookkeeping — the same source `multimux` renders its
/// DASH window from — so the origin asks for it rather than inferring it. A
/// presence check with no store of its own is the plain adapter.
pub trait SegmentProvider: Send + Sync {
    /// The program's published (sequence number, bytes) pairs, oldest first.
    /// The bytes are shared handles: a provider hands out the segment it
    /// already holds, never a copy.
    fn segments(&self) -> Vec<(SegmentSeq, Bytes)>;
}

impl<F> SegmentProvider for F
where
    F: Fn() -> Vec<(SegmentSeq, Bytes)> + Send + Sync,
{
    fn segments(&self) -> Vec<(SegmentSeq, Bytes)> {
        self()
    }
}

/// The tracks the origin should describe, given the `Trunk` it reads.
///
/// Like [`SegmentProvider`], which track set a program presents is the host's
/// own bookkeeping (the one its DASH window and HLS origin already use), so
/// the origin asks for it. A `Trunk`'s own announcement is the plain adapter
/// for a host that publishes there.
pub trait TrackProvider: Send + Sync {
    /// The program's current track specs, in manifest order.
    fn tracks(&self) -> Vec<TrackSpec>;
}

impl<F> TrackProvider for F
where
    F: Fn() -> Vec<TrackSpec> + Send + Sync,
{
    fn tracks(&self) -> Vec<TrackSpec> {
        self()
    }
}

/// The live Smooth origin over one `Trunk`.
pub struct SmoothOrigin {
    trunk: Arc<Trunk>,
    /// The init segment the trunk's segments were muxed with — the one thing
    /// no `Trunk` ring holds, and what a fragment request is re-demuxed
    /// against.
    init: Mutex<InitSlot>,
    /// The program's published segments.
    provider: Arc<dyn SegmentProvider>,
    /// The program's current track set, as the host records it.
    tracks: Arc<dyn TrackProvider>,
    isobmff_limits: isobmff::Limits,
    bitrate_estimate: BitrateEstimate,
    /// The plan built for the window it was last asked about; a request whose
    /// [`PlanKey`] is unchanged reuses it.
    plan_cache: Mutex<Option<CachedPlan>>,
    /// Held for the whole of a plan build, so concurrent requests that all
    /// miss build it once and the rest find it cached.
    build_gate: Mutex<()>,
    /// Packaged fragments of the cached plan's window, each built once.
    fragments: Mutex<HashMap<FragmentKey, FragmentSlot>>,
    #[cfg(test)]
    plan_builds: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    fragment_builds: std::sync::atomic::AtomicUsize,
}

/// The stored init segment and how many distinct ones have been stored.
#[derive(Default)]
struct InitSlot {
    bytes: Option<Bytes>,
    generation: u64,
}

/// What a [`Plan`] depends on: the init segment generation, the track set and
/// the window's segment sequence numbers. Equal keys yield equal plans.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanKey {
    init_generation: u64,
    tracks: Vec<TrackSpec>,
    window: Vec<SegmentSeq>,
}

struct CachedPlan {
    key: PlanKey,
    plan: Result<Arc<Plan>, SmoothOriginError>,
}

/// One packaged fragment: the stream, its `c@t` and the segment it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FragmentKey {
    kind: &'static str,
    ordinal: u32,
    start: u64,
    sequence: u32,
}

impl FragmentKey {
    fn new(stream: StreamKey, chunk: &ChunkTiming) -> Self {
        Self {
            kind: stream.kind.name(),
            ordinal: stream.ordinal,
            start: chunk.start,
            sequence: chunk.sequence.value(),
        }
    }

    fn is_in(&self, plan: &Plan) -> bool {
        plan.streams.iter().any(|stream| {
            stream.key.kind.name() == self.kind
                && stream.key.ordinal == self.ordinal
                && stream.chunks.iter().any(|chunk| {
                    chunk.start == self.start && chunk.sequence.value() == self.sequence
                })
        })
    }
}

/// A fragment packaged at most once; concurrent requests for it wait on the
/// first.
type FragmentSlot = Arc<OnceLock<Result<Bytes, SmoothOriginError>>>;

/// Everything one request reads: the plan for the window it saw, that window's
/// segments and the init segment they were planned against.
struct Snapshot {
    plan: Arc<Plan>,
    init: Bytes,
    segments: Vec<(SegmentSeq, Bytes)>,
}

/// What a [`SmoothOrigin`] is built from: every part is required, so
/// [`SmoothOriginConfig::new`] takes all of them.
#[non_exhaustive]
pub struct SmoothOriginConfig {
    /// The trunk whose segments the origin describes.
    pub trunk: Arc<Trunk>,
    /// Which published segments the origin presents.
    pub segments: Arc<dyn SegmentProvider>,
    /// The program's current track set.
    pub tracks: Arc<dyn TrackProvider>,
    /// The ISO BMFF reader's hostile-input caps for the segments it re-demuxes.
    pub isobmff_limits: isobmff::Limits,
    /// How the advertised `Bitrate` of each quality level is estimated.
    pub bitrate_estimate: BitrateEstimate,
}

impl SmoothOriginConfig {
    /// The origin's trunk, the segments it presents and the program's track set.
    pub fn new(
        trunk: Arc<Trunk>,
        segments: Arc<dyn SegmentProvider>,
        tracks: Arc<dyn TrackProvider>,
        isobmff_limits: isobmff::Limits,
        bitrate_estimate: BitrateEstimate,
    ) -> Self {
        Self {
            trunk,
            segments,
            tracks,
            isobmff_limits,
            bitrate_estimate,
        }
    }
}

impl SmoothOrigin {
    /// An origin over `config.trunk`; it describes whatever segments the
    /// trunk currently holds, once an init segment is stored and at least one
    /// track is announced.
    pub fn new(config: SmoothOriginConfig) -> Self {
        Self {
            trunk: config.trunk,
            init: Mutex::new(InitSlot::default()),
            provider: config.segments,
            tracks: config.tracks,
            isobmff_limits: config.isobmff_limits,
            bitrate_estimate: config.bitrate_estimate,
            plan_cache: Mutex::new(None),
            build_gate: Mutex::new(()),
            fragments: Mutex::new(HashMap::new()),
            #[cfg(test)]
            plan_builds: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            fragment_builds: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The `Trunk` this origin reads.
    pub fn trunk(&self) -> &Arc<Trunk> {
        &self.trunk
    }

    /// The streams this origin currently advertises, in manifest order — the
    /// vocabulary [`SmoothRequest::parse`] needs to read a request path.
    /// Empty while the trunk has nothing to describe.
    pub fn stream_keys(&self) -> Vec<StreamKey> {
        match self.snapshot() {
            Ok(snapshot) => snapshot
                .plan
                .streams
                .iter()
                .map(|stream| stream.key)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Store the fMP4 init segment the trunk's segments are muxed with — the
    /// one thing no `Trunk` ring holds, and what a fragment request is
    /// re-demuxed against. Storing the segment already held changes nothing,
    /// so a host may call this on every request without invalidating the
    /// cached plan.
    pub fn set_init(&self, bytes: impl Into<Bytes>) {
        let bytes = bytes.into();
        let mut slot = locked(&self.init);
        if slot.bytes.as_ref() == Some(&bytes) {
            return;
        }
        slot.bytes = Some(bytes);
        slot.generation = slot.generation.saturating_add(1);
    }

    /// The init segment currently stored, if any.
    pub fn init(&self) -> Option<Bytes> {
        locked(&self.init).bytes.clone()
    }

    /// The fragments currently advertised, in manifest order, or `None` while
    /// the trunk has nothing to advertise yet.
    pub fn fragments(&self) -> Result<Vec<FragmentLocation>, SmoothOriginError> {
        let snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(Unavailable::Waiting { .. }) => return Ok(Vec::new()),
            Err(Unavailable::Unusable(error)) => return Err(error),
        };
        Ok(snapshot
            .plan
            .streams
            .iter()
            .flat_map(|stream| {
                stream.chunks.iter().map(|chunk| FragmentLocation {
                    stream: stream.key,
                    start: chunk.start,
                    duration: chunk.duration,
                })
            })
            .collect())
    }

    /// Render the live client Manifest, or why it cannot be rendered yet
    /// (`EgressResponse::Await`) or at all (`EgressResponse::BadRequest`).
    pub fn manifest(&self, now: Instant, await_policy: AwaitPolicy) -> EgressResponse<String> {
        match self.snapshot() {
            Ok(snapshot) => EgressResponse::Ready {
                body: snapshot.plan.manifest.clone(),
                cache: CachePolicy::NoCache,
            },
            Err(Unavailable::Waiting {
                retry_no_earlier_than,
            }) => EgressResponse::pending(await_policy, now, retry_no_earlier_than),
            Err(Unavailable::Unusable(_)) => EgressResponse::BadRequest {
                reason: UNUSABLE_MANIFEST,
            },
        }
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Why no plan could be built: the trunk has nothing to describe yet, or what
/// it has cannot be described.
enum Unavailable {
    Waiting { retry_no_earlier_than: Instant },
    Unusable(SmoothOriginError),
}

impl From<SmoothOriginError> for Unavailable {
    fn from(error: SmoothOriginError) -> Self {
        Unavailable::Unusable(error)
    }
}

impl SmoothOrigin {
    /// The plan for the window the host presents now: the cached one when
    /// nothing it depends on has changed, otherwise a rebuilt one (built once
    /// however many requests miss together).
    fn snapshot(&self) -> Result<Snapshot, Unavailable> {
        let waiting = || Unavailable::Waiting {
            retry_no_earlier_than: Instant::from_nanos(0),
        };
        let (init, init_generation) = self.init_slot().ok_or_else(waiting)?;
        let specs = self.tracks.tracks();
        if specs.is_empty() {
            return Err(waiting());
        }
        let segments = self.provider.segments();
        if segments.is_empty() {
            return Err(waiting());
        }
        let key = plan_key(init_generation, &specs, &segments);
        let plan = match self.cached_plan(&key) {
            Some(cached) => cached,
            None => self.build(key, &specs, &init, &segments),
        }?;
        Ok(Snapshot {
            plan,
            init,
            segments,
        })
    }

    fn init_slot(&self) -> Option<(Bytes, u64)> {
        let slot = locked(&self.init);
        slot.bytes.clone().map(|bytes| (bytes, slot.generation))
    }

    fn cached_plan(&self, key: &PlanKey) -> Option<Result<Arc<Plan>, SmoothOriginError>> {
        locked(&self.plan_cache)
            .as_ref()
            .filter(|cached| cached.key == *key)
            .map(|cached| cached.plan.clone())
    }

    fn build(
        &self,
        key: PlanKey,
        specs: &[TrackSpec],
        init: &[u8],
        segments: &[(SegmentSeq, Bytes)],
    ) -> Result<Arc<Plan>, SmoothOriginError> {
        let _gate = locked(&self.build_gate);
        if let Some(cached) = self.cached_plan(&key) {
            return cached;
        }
        #[cfg(test)]
        self.plan_builds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let built = build_plan(
            specs,
            init,
            segments,
            self.isobmff_limits,
            &self.bitrate_estimate,
        )
        .map(Arc::new);
        self.retain_fragments_in(built.as_deref().ok());
        *locked(&self.plan_cache) = Some(CachedPlan {
            key,
            plan: built.clone(),
        });
        built
    }

    /// Drop every packaged fragment the new plan's window no longer holds, so
    /// the fragment cache never outgrows the window.
    fn retain_fragments_in(&self, plan: Option<&Plan>) {
        locked(&self.fragments).retain(|key, _| plan.is_some_and(|plan| key.is_in(plan)));
    }
}

fn plan_key(
    init_generation: u64,
    specs: &[TrackSpec],
    segments: &[(SegmentSeq, Bytes)],
) -> PlanKey {
    PlanKey {
        init_generation,
        tracks: specs.to_vec(),
        window: segments.iter().map(|(sequence, _)| *sequence).collect(),
    }
}

/// Resolve `specs` and the window's `segments` into the live plan.
fn build_plan(
    specs: &[TrackSpec],
    init: &[u8],
    segments: &[(SegmentSeq, Bytes)],
    limits: isobmff::Limits,
    estimate: &BitrateEstimate,
) -> Result<Plan, SmoothOriginError> {
    let mut ordinals: Vec<(SmoothStreamType, u32)> = Vec::new();
    let mut streams: Vec<StreamPlan> = Vec::new();
    for spec in specs {
        let codec = resolve_codec(&spec.config).map_err(|error| SmoothOriginError::Codec {
            track: spec.track_id.value(),
            reason: error.to_string(),
        })?;
        let key = StreamKey {
            kind: codec.stream_type,
            ordinal: match ordinals
                .iter_mut()
                .find(|(kind, _)| *kind == codec.stream_type)
            {
                Some((_, count)) => {
                    *count = count.saturating_add(1);
                    *count
                }
                None => {
                    let first = FIRST_STREAM_ORDINAL as u32;
                    ordinals.push((codec.stream_type, first));
                    first
                }
            },
        };
        let chunks = chunk_timeline(init, segments, spec, key, limits)?;
        if chunks.is_empty() {
            continue;
        }
        streams.push(StreamPlan {
            key,
            bitrate: estimate.advertised(&codec),
            codec,
            interleaved_ordinal: spec.track_id.value().saturating_sub(FIRST_TRACK_ID) + 1,
            chunks,
        });
    }
    if streams.is_empty() {
        return Err(SmoothOriginError::Codec {
            track: 0,
            reason: "the window carries none of the trunk's tracks".to_string(),
        });
    }
    let mut plan = Plan {
        manifest: String::new(),
        streams,
    };
    plan.manifest = plan
        .manifest()
        .to_xml()
        .map_err(|e| SmoothOriginError::Manifest {
            reason: e.to_string(),
        })?;
    Ok(plan)
}

/// Track ids are 1-based, so the first interleaved track is ordinal 1.
const FIRST_TRACK_ID: u32 = 1;

/// One track's chunk timeline over the window, in the track's own timeline.
/// A chunk always starts at its segment's own first-sample time, so its start
/// depends on no other segment and never changes while it is listed. It lasts
/// its fragment's `trun` sum, cut back to the start of the next chunk when the
/// stated durations run past it, so a chunk's duration only ever gets
/// shorter, once, when its successor arrives; `c@d` may then be less than the
/// `trun` sum, and the start names the chunk. A segment that starts at or
/// before the start of the chunk before it (a clock step back) lists no chunk:
/// the manifest's starts must rise.
fn chunk_timeline(
    init: &[u8],
    segments: &[(SegmentSeq, Bytes)],
    spec: &TrackSpec,
    key: StreamKey,
    limits: isobmff::Limits,
) -> Result<Vec<ChunkTiming>, SmoothOriginError> {
    let packager = SmoothPackager;
    let mut demux = SegmentDemux::new(init, limits).map_err(|error| SmoothOriginError::Codec {
        track: spec.track_id.value(),
        reason: error.to_string(),
    })?;
    let mut chunks: Vec<ChunkTiming> = Vec::with_capacity(segments.len());
    for (sequence, bytes) in segments.iter().filter(|(_, bytes)| !bytes.is_empty()) {
        let tracks =
            segment_tracks(&mut demux, bytes).map_err(|reason| SmoothOriginError::Codec {
                track: spec.track_id.value(),
                reason,
            })?;
        let Some(track) = find_track(&tracks, key) else {
            continue;
        };
        let Some(first) = track.samples.first() else {
            continue;
        };
        let timescale = track.spec.timescale;
        let own_start = to_smooth_ticks(decode_ticks(first), timescale);
        if chunks.last().is_some_and(|chunk| own_start <= chunk.start) {
            continue;
        }
        let Ok(fragment) = packager.package_track_fragment(
            &track.spec,
            &track.samples,
            sequence.value(),
            own_start,
        ) else {
            continue;
        };
        if let Some(before) = chunks.last_mut() {
            before.duration = before.duration.min(own_start - before.start);
        }
        chunks.push(ChunkTiming {
            sequence: *sequence,
            start: own_start,
            duration: fragment.summary.duration,
        });
    }
    Ok(chunks)
}

/// A sample's decode time in its track's ticks: a sample without a `dts`
/// starts at 0, and a negative one (only a rebased B-frame lead-in) has no
/// earlier position to report.
fn decode_ticks(sample: &Sample) -> u64 {
    let dts = sample.timing.and_then(|t| t.dts()).unwrap_or(0).max(0);
    u64::try_from(dts).unwrap_or(u64::MAX)
}

/// The demuxer's report for a media segment damaged mid-box.
const DAMAGED_SEGMENT: &str = "the media segment is damaged";

/// Feed one media segment on `demux`, rendering the demuxer's refusals: a
/// segment the demuxer reports as damaged is the error it used to be when the
/// whole init-plus-segment demux failed.
fn segment_tracks(demux: &mut SegmentDemux, segment: &[u8]) -> Result<Vec<Track>, String> {
    let parsed = demux.segment(segment).map_err(|error| error.to_string())?;
    if parsed.damaged {
        return Err(DAMAGED_SEGMENT.to_string());
    }
    Ok(parsed.tracks)
}

/// The demuxed track a [`StreamKey`] names: the `ordinal`-th track of its kind
/// in the segment's own interleaved track order.
fn find_track(tracks: &[Track], key: StreamKey) -> Option<&Track> {
    tracks
        .iter()
        .filter(|track| stream_kind(&track.spec.config) == Some(key.kind))
        .nth(usize::try_from(key.ordinal.checked_sub(1)?).ok()?)
}

/// The stream kind a track's codec maps to, or `None` for a codec MS-SSTR (as
/// implemented here) cannot carry.
fn stream_kind(config: &transmux::CodecConfig) -> Option<SmoothStreamType> {
    match config {
        transmux::CodecConfig::Avc { .. } => Some(SmoothStreamType::Video),
        transmux::CodecConfig::Aac { .. } => Some(SmoothStreamType::Audio),
        transmux::CodecConfig::Subtitle {
            sample_entry: Some(_),
            ..
        } => Some(SmoothStreamType::Text),
        _ => None,
    }
}

impl ServedEgress for SmoothOrigin {
    type Request = SmoothRequest;
    type Body = SmoothBody;

    fn resolve(
        &self,
        request: SmoothRequest,
        now: Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<SmoothBody> {
        self.answer(request, now, await_policy)
    }

    fn is_warm(&self, request: &SmoothRequest) -> bool {
        let Some((_, init_generation)) = self.init_slot() else {
            return true;
        };
        let specs = self.tracks.tracks();
        let segments = self.provider.segments();
        if specs.is_empty() || segments.is_empty() {
            return true;
        }
        let Some(cached) = self.cached_plan(&plan_key(init_generation, &specs, &segments)) else {
            return false;
        };
        let (Ok(plan), SmoothRequest::Fragment { stream, start, .. }) = (cached, request) else {
            return true;
        };
        let Some((_, chunk)) = plan.chunk(*stream, *start) else {
            return true;
        };
        locked(&self.fragments)
            .get(&FragmentKey::new(*stream, &chunk))
            .is_some_and(|slot| slot.get().is_some())
    }

    fn prepare(&self, request: SmoothRequest) {
        drop(self.answer(
            request,
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(0)),
        ));
    }
}

impl SmoothOrigin {
    fn answer(
        &self,
        request: SmoothRequest,
        now: Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<SmoothBody> {
        let snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(Unavailable::Waiting {
                retry_no_earlier_than,
            }) => return EgressResponse::pending(await_policy, now, retry_no_earlier_than),
            Err(Unavailable::Unusable(_)) => {
                return EgressResponse::BadRequest {
                    reason: UNUSABLE_MANIFEST,
                };
            }
        };
        match request {
            SmoothRequest::Manifest => EgressResponse::Ready {
                body: SmoothBody::Manifest(snapshot.plan.manifest.clone()),
                cache: CachePolicy::NoCache,
            },
            SmoothRequest::Fragment {
                stream,
                bitrate,
                start,
            } => match snapshot.plan.chunk(stream, start) {
                Some((stream, chunk)) if bitrate == stream.bitrate => {
                    match self.fragment(&stream, chunk, &snapshot) {
                        Ok(Some(bytes)) => EgressResponse::Ready {
                            body: SmoothBody::Fragment(bytes),
                            cache: CachePolicy::Immutable,
                        },
                        Ok(None) => EgressResponse::NotFound,
                        Err(_) => EgressResponse::BadRequest {
                            reason: UNUSABLE_FRAGMENT,
                        },
                    }
                }
                _ => EgressResponse::NotFound,
            },
        }
    }
}

impl SmoothOrigin {
    /// Build the fragment for `chunk` of `stream` from the window segment it
    /// came from: demux, take the track, and re-mux one fragment whose `tfxd`
    /// is the manifest's `c@t`.
    ///
    /// `Ok(None)` is a fragment the window no longer holds: its segment left
    /// between describing the window and reading it back, which is the same
    /// "gone" answer as a start time outside it, not a broken request.
    fn fragment(
        &self,
        stream: &StreamPlan,
        chunk: ChunkTiming,
        snapshot: &Snapshot,
    ) -> Result<Option<Bytes>, SmoothOriginError> {
        let Some((_, bytes)) = snapshot
            .segments
            .iter()
            .find(|(sequence, _)| *sequence == chunk.sequence)
        else {
            return Ok(None);
        };
        let key = FragmentKey::new(stream.key, &chunk);
        let slot = Arc::clone(locked(&self.fragments).entry(key).or_default());
        slot.get_or_init(|| {
            #[cfg(test)]
            self.fragment_builds
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            package_fragment(stream, &chunk, &snapshot.init, bytes, self.isobmff_limits)
        })
        .clone()
        .map(Some)
    }
}

/// Demux `bytes` and re-mux the `chunk` of `stream` as one fragment whose
/// `tfxd` is the manifest's `c@t`.
fn package_fragment(
    stream: &StreamPlan,
    chunk: &ChunkTiming,
    init: &[u8],
    bytes: &[u8],
    limits: isobmff::Limits,
) -> Result<Bytes, SmoothOriginError> {
    let mut demux = SegmentDemux::new(init, limits).map_err(|error| SmoothOriginError::Codec {
        track: stream.interleaved_ordinal,
        reason: error.to_string(),
    })?;
    let tracks = segment_tracks(&mut demux, bytes).map_err(|reason| SmoothOriginError::Codec {
        track: stream.interleaved_ordinal,
        reason,
    })?;
    let track = find_track(&tracks, stream.key).ok_or(SmoothOriginError::Codec {
        track: stream.interleaved_ordinal,
        reason: "the segment does not carry the requested stream".to_string(),
    })?;
    let fragment = SmoothPackager
        .package_track_fragment(
            &track.spec,
            &track.samples,
            chunk.sequence.value(),
            chunk.start,
        )
        .map_err(|error| SmoothOriginError::Codec {
            track: stream.interleaved_ordinal,
            reason: error.to_string(),
        })?;
    Ok(fragment.bytes)
}

impl SmoothRequest {
    /// Parse a request from a fragment path or its file name
    /// (`QualityLevels(BITRATE)/Fragments(KIND=START)`, MS-SSTR §2.2.3), or a
    /// Manifest file name. `kinds` supplies the advertised stream ordinals the
    /// `KIND` token may name (`video`, `audio`, `text`, and `TYPE_N`). `None`
    /// for an unrecognised path.
    pub fn parse(path: &str, kinds: &[StreamKey]) -> Option<SmoothRequest> {
        let manifest_name = path.rsplit('/').find(|segment| !segment.is_empty())?;
        if manifest_name == MANIFEST_FILE_NAME {
            return Some(SmoothRequest::Manifest);
        }
        // The URL template has two path segments: `QualityLevels(N)` and
        // `Fragments(KIND=START)` (relative to the Manifest's own directory).
        let mut trailing = path
            .rsplit('/')
            .filter(|segment| !segment.is_empty())
            .take(TEMPLATE_PATH_SEGMENT_COUNT);
        let fragment = trailing.next()?;
        let quality = trailing.next()?.strip_prefix(QUALITY_LEVELS_PREFIX)?;
        let bitrate = broadcast_net::canonical::decimal(quality.strip_suffix(')')?)?;
        let (kind, start) = fragment.strip_prefix(FRAGMENTS_SEGMENT)?.split_once('=')?;
        let start = broadcast_net::canonical::decimal(start.strip_suffix(')')?)?;
        let stream = kinds
            .iter()
            .copied()
            .find(|key| key.name() == kind)
            .or_else(|| kinds.iter().copied().find(|key| key.kind.name() == kind))?;
        Some(SmoothRequest::Fragment {
            stream,
            bitrate,
            start,
        })
    }
}

/// The bad-request reason a manifest answers when a track it must describe has
/// no usable Smooth codec description.
const UNUSABLE_MANIFEST: &str =
    "a track has no usable Smooth Streaming codec description; the Manifest cannot be rendered";

/// The bad-request reason a fragment answers when its segment cannot be
/// re-muxed into the requested stream's fragment.
const UNUSABLE_FRAGMENT: &str = "the requested fragment cannot be built from the live window";

/// The file name of the client Manifest (MS-SSTR §2.2.1).
pub const MANIFEST_FILE_NAME: &str = "Manifest";

#[cfg(test)]
mod tests {
    use broadcast_core::timescale::Timescale;
    use std::num::NonZeroUsize;
    use std::time::Duration;
    use test_harness::values::timescale;

    use broadcast_bitstream::AudioSpecificConfig;
    use broadcast_smooth::StreamType;
    use isobmff::smooth::fragment_tfxd;
    use isobmff::{
        AVCConfigurationBox, DecoderConfigDescriptor, DecoderSpecificInfo, ESDescriptor, EsdsBox,
        SLConfigDescriptor,
    };

    use broadcast_core::ids::TrackId;
    use media_plane::trunk::SegmentEntry;
    use transmux::avc_config_from_sprop;
    use transmux::ll_hls::LlHlsSegmenter;
    use transmux::{CodecConfig, TrackSpec};

    use super::*;

    fn test_bitrate_estimate() -> BitrateEstimate {
        BitrateEstimate {
            min_audio_bps: 64_000,
            max_audio_bps: 320_000,
            min_video_bps: 500_000,
            max_video_bps: 20_000_000,
            video_bits_per_pixel: 4,
            default_video_width: 1280,
            default_video_height: 720,
            default_sampling_rate: 48_000,
            default_channels: 2,
        }
    }

    /// The SPS/PPS pair of a real H.264 stream, as an `sprop-parameter-sets`
    /// value: its SPS decodes to 640x480.
    const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
    /// The SPS's coded width (the `sprop-parameter-sets` stream is 640x360).
    const SPROP_WIDTH: u32 = 640;
    /// The SPS's coded height.
    const SPROP_HEIGHT: u32 = 480;
    /// Video timescale: the H.264 clock.
    const VIDEO_TIMESCALE: Timescale = broadcast_core::timescale!(90_000);
    /// A 30 fps frame duration in `VIDEO_TIMESCALE` ticks.
    const FRAME_DUR: u32 = VIDEO_TIMESCALE.get() / 30;
    /// Frames per segment: two seconds of video.
    const FRAMES_PER_SEGMENT: u32 = 60;
    /// Repeat requests the cache tests make over one window.
    const REQUESTS: usize = 8;
    /// Segments published per test route.
    const SEGMENTS: u32 = 2;
    /// The AAC media timescale, in ticks per second.
    const AUDIO_TIMESCALE: Timescale = broadcast_core::timescale!(48_000);
    /// AAC-LC frame duration, in `AUDIO_TIMESCALE` ticks (1024 samples).
    const AAC_FRAME_DUR: u32 = 1024;
    /// Sample rate the AAC config reports.
    const SAMPLE_RATE: u32 = 48_000;
    /// Channel count the AAC config reports.
    const CHANNELS: u16 = 2;
    /// An AAC-LC `AudioSpecificConfig` for 48 kHz stereo (`0x11 0x90`).
    const ASC_48K_STEREO: [u8; 2] = [0x11, 0x90];
    /// `SLConfigDescriptor@predefined` 2: the MP4-storage form (ISO/IEC
    /// 14496-14 §3.1.2).
    const SL_CONFIG_PREDEFINED_MP4: u8 = 2;
    /// The `stpp` namespace a TTML track carries.
    const TTML_NAMESPACE: &str = "http://www.w3.org/ns/ttml";
    /// The `sprop-parameter-sets` the golden Manifest is rendered from: a
    /// Baseline-profile SPS that decodes to the 1280x720 the golden records,
    /// plus its PPS.
    ///
    /// The golden's own `CodecPrivateData` records a truncated 4-byte SPS
    /// (`00000001674D401F`), a placeholder an earlier hand-built config_
    /// carried rather than a decodable record, so it cannot be the source of
    /// the geometry. The same geometry cannot be reached by editing it either:
    /// the size fields are `pic_width_in_mbs_minus1 = 79` and
    /// `pic_height_in_map_units_minus1 = 44`, which need more than the 17 and
    /// 16 bits a 4-byte SPS leaves. The values below are the ones this pair
    /// actually produces.
    const GOLDEN_SPROP: &str = "Z0LAH/QCgC3AgA==,aO48gA==";
    /// Segment duration published to the trunk.
    const SEGMENT_DURATION: Duration = Duration::from_secs(2);
    /// [`SEGMENT_DURATION`] in nanoseconds, for the trunk's timeline position.
    const SEGMENT_NANOS: u64 = 2_000_000_000;

    /// An `avcC` box from the real SPS/PPS pair above.
    fn avc_config() -> AVCConfigurationBox {
        avc_config_from_sprop(SPROP).expect("valid sprop")
    }

    /// A video track (id `1`) whose `CodecConfig` reports **no** geometry — the
    /// shape RTP/WHEP ingest builds before the SPS is known.
    fn video_spec() -> TrackSpec {
        TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc_config(),
                width: 0,
                height: 0,
            },
        )
    }

    /// An `esds` carrying `dsi` as its DecoderSpecificInfo, or none when `dsi`
    /// is `None`.
    fn esds(dsi: Option<Vec<u8>>) -> EsdsBox {
        let decoder = DecoderConfigDescriptor::new(
            0x40,
            0x15,
            false,
            0,
            0,
            0,
            dsi.map(DecoderSpecificInfo::new),
        );
        EsdsBox::new(ESDescriptor::new(
            1,
            0,
            Some(decoder),
            Some(SLConfigDescriptor::new(vec![SL_CONFIG_PREDEFINED_MP4])),
        ))
    }

    /// An AAC track with the given id.
    fn audio_spec(track_id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(track_id),
            AUDIO_TIMESCALE,
            CodecConfig::Aac {
                esds: esds(Some(ASC_48K_STEREO.to_vec())),
                sample_rate: SAMPLE_RATE,
                channel_count: CHANNELS,
                sample_size: AAC_BITS_PER_SAMPLE,
            },
        )
    }

    /// A TTML (`stpp`) subtitle track with the given id.
    fn subtitle_spec(track_id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(track_id),
            timescale(1000),
            CodecConfig::Subtitle {
                format: transmux::ir::SubtitleFormat::Ttml,
                sample_entry: Some(transmux::pipeline::SubtitleSampleEntry::Ttml(
                    isobmff::subtitle_entries::XmlSubtitleSampleEntry::new(TTML_NAMESPACE),
                )),
            },
        )
    }

    fn trunk() -> Arc<Trunk> {
        Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(NonZeroUsize::new(8).expect("non-zero"))
                .with_sparse_capacity(NonZeroUsize::new(8).expect("non-zero"))
                .with_segment_capacity(NonZeroUsize::new(8).expect("non-zero"))
                .with_event_capacity(NonZeroUsize::new(8).expect("non-zero"))
                .with_part_capacity(NonZeroUsize::new(8).expect("non-zero")),
        )
    }

    /// A trunk whose segment log holds every test segment.
    fn big_trunk() -> Arc<Trunk> {
        Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(NonZeroUsize::new(64).expect("non-zero"))
                .with_sparse_capacity(NonZeroUsize::new(64).expect("non-zero"))
                .with_segment_capacity(NonZeroUsize::new(64).expect("non-zero"))
                .with_event_capacity(NonZeroUsize::new(64).expect("non-zero"))
                .with_part_capacity(NonZeroUsize::new(64).expect("non-zero")),
        )
    }

    /// Everything a published route holds: the trunk and its init segment.
    struct Route {
        trunk: Arc<Trunk>,
        init: Vec<u8>,
        published: Vec<(SegmentSeq, Bytes)>,
        specs: Vec<TrackSpec>,
    }

    impl Route {
        /// The track specs this route published.
        fn specs(&self) -> Vec<TrackSpec> {
            self.specs.clone()
        }

        /// The provider handing back this route's published segments.
        fn published(&self) -> impl Fn() -> Vec<(SegmentSeq, Bytes)> + Send + Sync + 'static {
            let published = self.published.clone();
            move || published.clone()
        }
    }

    /// Publish `specs` through a real LL-HLS segmenter: `SEGMENTS` two-second
    /// segments of video and/or audio, and one subtitle sample per video frame.
    fn publish(specs: Vec<TrackSpec>) -> Route {
        let trunk = big_trunk();
        let mut segmenter = LlHlsSegmenter::with_part_target(
            specs.clone(),
            transmux::VIDEO_CLOCK_TIMESCALE,
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(500),
            test_harness::pending_limits(),
        )
        .expect("segmenter builds");
        let truncated = trunk.writer().expect("fresh trunk");
        truncated.set_tracks(specs.clone());
        let writer = trunk.segment_writer().expect("fresh trunk");
        let init = segmenter.init_segment().expect("init segment");
        let mut published = 0u32;
        let mut window: Vec<(SegmentSeq, Bytes)> = Vec::new();
        for index in 0..SEGMENTS * FRAMES_PER_SEGMENT {
            let dts = i64::from(index) * i64::from(FRAME_DUR);
            for spec in &specs {
                let sample = match spec.config {
                    CodecConfig::Avc { .. } => Sample::new(
                        vec![0xAA_u8.wrapping_add((index % 251) as u8); 64],
                        Some(dts),
                        Some(dts),
                        Some(FRAME_DUR),
                        index % FRAMES_PER_SEGMENT == 0,
                    ),
                    CodecConfig::Aac { .. } => {
                        let dts = i64::from(index) * i64::from(AAC_FRAME_DUR);
                        Sample::new(
                            vec![0x5A; 32],
                            Some(dts),
                            Some(dts),
                            Some(AAC_FRAME_DUR),
                            true,
                        )
                    }
                    _ => Sample::new(vec![0x54; 8], Some(dts), Some(dts), Some(FRAME_DUR), true),
                }
                .expect("valid timing");
                segmenter.push(spec.track_id, sample).expect("push");
            }
            for segment in segmenter.take_ready_segments() {
                publish_segment(&writer, segment, &mut published, &mut window);
            }
        }
        segmenter.flush().expect("flush");
        for segment in segmenter.take_ready_segments() {
            publish_segment(&writer, segment, &mut published, &mut window);
        }
        Route {
            trunk,
            init,
            published: window,
            specs,
        }
    }

    /// The video was away for 500 s, more than one `trun` duration can state.
    #[test]
    fn a_picture_that_lasts_longer_than_a_fragment_can_state_loses_nothing() {
        const TICKS_PER_S: u64 = 10_000_000;
        let away = 500 * VIDEO_TIMESCALE.get();
        let mut route = publish(vec![video_spec(), audio_spec(2)]);
        let mut segmenter = LlHlsSegmenter::with_part_target(
            route.specs(),
            transmux::VIDEO_CLOCK_TIMESCALE,
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(500),
            test_harness::pending_limits(),
        )
        .expect("segmenter builds");
        let video = TrackId::new(1);
        for frame in 0..180_u32 {
            if frame == 60 {
                segmenter.leave_gap(video, u64::from(away)).expect("gap");
            }
            let sample = Sample::new(vec![0; 9], None, None, Some(FRAME_DUR), frame % 60 == 0);
            let sample = sample.expect("valid timing");
            segmenter.push(video, sample).expect("push");
        }
        segmenter.flush().expect("flush");
        route.init = segmenter.init_segment().expect("init");
        let segments = segmenter.take_ready_segments().into_iter();
        route.published = (1..)
            .map(SegmentSeq::new)
            .zip(segments.map(|s| Bytes::from(s.bytes)))
            .collect();

        let origin = origin(&route);
        let manifest = manifest(&route);
        let stream = &manifest.streams[0];
        let chunks = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("chunks");
        let starts: Vec<u64> = chunks.iter().map(|(t, _)| t / TICKS_PER_S).collect();
        assert_eq!(starts, [0, 502, 504]);
        assert!(chunks[0].1 > 429 * TICKS_PER_S, "{chunks:?}");
        for (start, duration) in chunks {
            let request = SmoothRequest::Fragment {
                stream: keys(&route)[0],
                bitrate: stream.qualities[0].bitrate,
                start,
            };
            let policy = AwaitPolicy::new(Instant::from_nanos(u64::MAX));
            let EgressResponse::Ready {
                body: SmoothBody::Fragment(bytes),
                ..
            } = origin.resolve(request, Instant::from_nanos(0), policy)
            else {
                panic!("no fragment at {start}");
            };
            let tfxd = isobmff::smooth::fragment_tfxd(&bytes).expect("a tfxd");
            assert_eq!(tfxd, isobmff::smooth::TfxdBox::new(start, duration));
        }
    }

    /// Time the source did not deliver is a segment without bytes: the
    /// manifest keeps the time (each chunk starts where its segment starts),
    /// lists no chunk for it, and every chunk it lists serves a fragment.
    #[test]
    fn a_segment_without_bytes_leaves_its_time_unlisted_and_the_rest_in_place() {
        const TICKS_PER_S: u64 = 10_000_000;
        let patterns: [&[bool]; 6] = [
            &[false, true, false],
            &[false, true, true, false],
            &[true, false, false],
            &[false, false, true],
            &[true, true, false, true, true],
            &[false, true, true, false, true],
        ];
        for pattern in patterns {
            let mut route = publish(vec![video_spec()]);
            let mut segmenter = LlHlsSegmenter::with_part_target(
                route.specs(),
                transmux::VIDEO_CLOCK_TIMESCALE,
                std::time::Duration::from_secs(2),
                std::time::Duration::from_millis(500),
                test_harness::pending_limits(),
            )
            .expect("segmenter builds");
            let video = TrackId::new(1);
            let frames = u32::try_from(pattern.len()).expect("short") * FRAMES_PER_SEGMENT;
            for frame in 0..frames {
                let sample = Sample::new(vec![0; 9], None, None, Some(FRAME_DUR), frame % 60 == 0);
                segmenter
                    .push(video, sample.expect("valid timing"))
                    .expect("push");
            }
            segmenter.flush().expect("flush");
            route.init = segmenter.init_segment().expect("init");
            let segments = segmenter.take_ready_segments().into_iter();
            route.published = (1..)
                .map(SegmentSeq::new)
                .zip(segments.zip(pattern))
                .map(|(seq, (segment, empty))| {
                    let bytes = if *empty {
                        Bytes::new()
                    } else {
                        Bytes::from(segment.bytes)
                    };
                    (seq, bytes)
                })
                .collect();
            assert_eq!(route.published.len(), pattern.len());

            let origin = origin(&route);
            let manifest = manifest(&route);
            let stream = &manifest.streams[0];
            let chunks = stream
                .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
                .expect("chunks");
            let expected: Vec<(u64, u64)> = (0u64..)
                .zip(pattern)
                .filter(|(_, empty)| !**empty)
                .map(|(at, _)| (at * 2 * TICKS_PER_S, 2 * TICKS_PER_S))
                .collect();
            assert_eq!(chunks, expected, "{pattern:?}");
            for (start, _) in chunks {
                let response =
                    fragment_request(&origin, keys(&route)[0], stream.qualities[0].bitrate, start);
                assert!(!fragment_bytes(response).is_empty(), "{pattern:?} {start}");
            }
        }
    }

    /// A stretch of both or one of the tracks the source did not deliver.
    struct Outage {
        at_frame: u32,
        seconds: u64,
        video: bool,
        audio: bool,
    }

    /// Where each segment's pictures start against a continuous timeline, in
    /// ticks of the video clock: a last picture stated too long overlaps the
    /// next segment (`Overlap`), a decode time jitters (`Jitter`), the clock
    /// steps back from segment 6 on (`StepBack`; a step of 10 s puts the
    /// segments behind it before the start of the chunk listed already).
    #[derive(Clone, Copy)]
    enum Shape {
        Steady,
        Overlap,
        Jitter,
        StepBack { ticks: i64, leaves_out: bool },
    }

    impl Shape {
        fn shift(self, segment: usize) -> i64 {
            const FRAME: i64 = 3_000;
            let pattern = i64::try_from(segment * 37 % 121).expect("small") - 60;
            match self {
                Shape::Steady => 0,
                Shape::Overlap => -[0, FRAME, 1, 0, 2 * FRAME, 270][segment % 6],
                Shape::Jitter if segment > 0 => pattern * 90,
                Shape::Jitter => 0,
                Shape::StepBack { ticks, .. } if segment >= 6 => -ticks,
                Shape::StepBack { .. } => 0,
            }
        }
    }

    type Located = ([u8; 4], std::ops::Range<usize>);

    fn children(data: &[u8], range: std::ops::Range<usize>) -> Vec<Located> {
        let mut found = Vec::new();
        let mut at = range.start;
        while at + 8 <= range.end {
            let size = u32::from_be_bytes(data[at..at + 4].try_into().expect("four")) as usize;
            let kind: [u8; 4] = data[at + 4..at + 8].try_into().expect("four");
            if size < 8 || at + size > range.end {
                break;
            }
            found.push((kind, at + 8..at + size));
            at += size;
        }
        found
    }

    /// `segment` with the `tfdt` of `track` moved by `by` ticks.
    fn moved(segment: &[u8], track: u32, by: i64) -> Bytes {
        let mut out = segment.to_vec();
        for (_, moof) in children(segment, 0..segment.len())
            .into_iter()
            .filter(|(kind, _)| kind == b"moof")
        {
            for (_, traf) in children(segment, moof)
                .into_iter()
                .filter(|(kind, _)| kind == b"traf")
            {
                let parts = children(segment, traf);
                let part = |name: &[u8; 4]| {
                    parts
                        .iter()
                        .find(|(k, _)| k == name)
                        .expect("box")
                        .1
                        .clone()
                };
                let tfhd = part(b"tfhd");
                let id = u32::from_be_bytes(
                    segment[tfhd.start + 4..tfhd.start + 8]
                        .try_into()
                        .expect("four"),
                );
                if id != track {
                    continue;
                }
                let tfdt = part(b"tfdt");
                let time = tfdt.start + 4;
                if segment[tfdt.start] == 0 {
                    let was = i64::from(u32::from_be_bytes(
                        segment[time..time + 4].try_into().expect("four"),
                    ));
                    let now = u32::try_from((was + by).max(0)).expect("a time");
                    out[time..time + 4].copy_from_slice(&now.to_be_bytes());
                } else {
                    let was = i64::try_from(u64::from_be_bytes(
                        segment[time..time + 8].try_into().expect("eight"),
                    ))
                    .expect("a time");
                    let now = u64::try_from((was + by).max(0)).expect("a time");
                    out[time..time + 8].copy_from_slice(&now.to_be_bytes());
                }
            }
        }
        Bytes::from(out)
    }

    /// One source: its clocks, its outages and one picture that lasts longer
    /// than the others (`(frame, seconds)`).
    struct Source {
        shape: Shape,
        name: &'static str,
        video_rate: u32,
        frame_duration: u32,
        audio_rate: u32,
        audio_frame: u32,
        outages: &'static [Outage],
        long_frame: Option<(u32, u64)>,
    }

    const SOURCE_FRAMES: u32 = 1500;
    const WINDOW_SEGMENTS: usize = 6;

    const fn outage(at_frame: u32, seconds: u64, video: bool, audio: bool) -> Outage {
        Outage {
            at_frame,
            seconds,
            video,
            audio,
        }
    }

    const fn source(
        name: &'static str,
        video_rate: u32,
        frame_duration: u32,
        audio_rate: u32,
        outages: &'static [Outage],
        long_frame: Option<(u32, u64)>,
    ) -> Source {
        Source {
            shape: Shape::Steady,
            name,
            video_rate,
            frame_duration,
            audio_rate,
            audio_frame: AAC_FRAME_DUR,
            outages,
            long_frame,
        }
    }

    fn shaped(name: &'static str, shape: Shape) -> Source {
        Source {
            shape,
            ..source(name, 90_000, 3_000, 48_000, &[], None)
        }
    }

    fn lossy_route(source: &Source) -> Route {
        let video = TrackId::new(1);
        let audio = TrackId::new(2);
        let mut video_spec = video_spec();
        video_spec.timescale = test_harness::values::timescale(source.video_rate);
        let mut audio_spec = audio_spec(2);
        audio_spec.timescale = test_harness::values::timescale(source.audio_rate);
        let specs = vec![video_spec, audio_spec];
        let mut segmenter = LlHlsSegmenter::with_part_target(
            specs.clone(),
            transmux::VIDEO_CLOCK_TIMESCALE,
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(500),
            test_harness::pending_limits(),
        )
        .expect("segmenter builds");
        let (video_rate, audio_rate) = (u64::from(source.video_rate), u64::from(source.audio_rate));
        let (mut video_time, mut audio_time) = (0u64, 0u64);
        for frame in 0..SOURCE_FRAMES {
            for lost in source.outages.iter().filter(|o| o.at_frame == frame) {
                if lost.video {
                    segmenter
                        .leave_gap(video, lost.seconds * video_rate)
                        .expect("gap");
                    video_time += lost.seconds * video_rate;
                }
                if lost.audio {
                    segmenter
                        .leave_gap(audio, lost.seconds * audio_rate)
                        .expect("gap");
                    audio_time += lost.seconds * audio_rate;
                }
            }
            let duration = match source.long_frame {
                Some((at, seconds)) if at == frame => {
                    u32::try_from(seconds * video_rate).expect("a duration")
                }
                _ => source.frame_duration,
            };
            let picture = Sample::new(vec![0; 9], None, None, Some(duration), frame % 60 == 0);
            segmenter
                .push(video, picture.expect("valid timing"))
                .expect("push");
            video_time += u64::from(duration);
            while audio_time * video_rate <= video_time * audio_rate {
                let sound = Sample::new(vec![0x5A; 9], None, None, Some(source.audio_frame), true);
                segmenter
                    .push(audio, sound.expect("valid timing"))
                    .expect("push");
                audio_time += u64::from(source.audio_frame);
            }
        }
        segmenter.flush().expect("flush");
        let init = segmenter.init_segment().expect("init");
        let published = (1..)
            .map(SegmentSeq::new)
            .zip(
                segmenter
                    .take_ready_segments()
                    .into_iter()
                    .enumerate()
                    .map(|(at, segment)| moved(&segment.bytes, 1, source.shape.shift(at))),
            )
            .collect();
        Route {
            trunk: big_trunk(),
            init,
            published,
            specs,
        }
    }

    /// Slide the window over every segment of `source`: a chunk keeps its
    /// start for as long as it is listed and its duration only ever gets
    /// shorter, once, by the overlap with its successor, the manifest states
    /// what the plan holds with rising starts, and every listed chunk serves
    /// a fragment that carries the listed start.
    fn assert_chunks_keep_their_times(source: &Source) {
        let name = source.name;
        let route = lossy_route(source);
        assert!(route.published.len() > WINDOW_SEGMENTS, "{name}");
        let (origin, window) = sliding(&route, WINDOW_SEGMENTS);
        let mut first_seen: std::collections::HashMap<(String, u32), (u64, u64, u32)> =
            std::collections::HashMap::new();
        for first in 0..=route.published.len() - WINDOW_SEGMENTS {
            *locked(&window) = route.published[first..first + WINDOW_SEGMENTS].to_vec();
            let plan = origin.snapshot().ok().expect("a snapshot").plan;
            let manifest = SmoothManifest::parse(
                &match render(&origin) {
                    EgressResponse::Ready { body, .. } => body,
                    other => panic!("{name}: {other:?}"),
                },
                test_harness::limits::smooth_limits(),
            )
            .expect("manifest parses");
            for (stream, index) in plan.streams.iter().zip(&manifest.streams) {
                let listed = index
                    .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
                    .unwrap_or_else(|e| panic!("{name} window {first}: {e}"));
                let held: Vec<(u64, u64)> = stream
                    .chunks
                    .iter()
                    .map(|c| (c.start, c.duration))
                    .collect();
                assert_eq!(listed, held, "{name} window {first}");
                let mut demux = SegmentDemux::new(&route.init, test_harness::isobmff_limits())
                    .expect("init demuxes");
                let carrying: Vec<SegmentSeq> = locked(&window)
                    .iter()
                    .filter(|(_, bytes)| {
                        segment_tracks(&mut demux, bytes).is_ok_and(|tracks| {
                            find_track(&tracks, stream.key).is_some_and(|t| !t.samples.is_empty())
                        })
                    })
                    .map(|(sequence, _)| *sequence)
                    .collect();
                let listed_sequences: Vec<SegmentSeq> =
                    stream.chunks.iter().map(|c| c.sequence).collect();
                if matches!(
                    source.shape,
                    Shape::StepBack {
                        leaves_out: true,
                        ..
                    }
                ) {
                    assert!(
                        listed_sequences.iter().all(|s| carrying.contains(s)),
                        "{name} window {first}"
                    );
                } else {
                    assert_eq!(listed_sequences, carrying, "{name} window {first}");
                }
                assert!(
                    held.windows(2).all(|w| w[0].0 < w[1].0),
                    "{name} window {first}: {held:?}"
                );
                for chunk in &stream.chunks {
                    let at = (stream.key.name(), chunk.sequence.value());
                    let seen =
                        first_seen
                            .entry(at.clone())
                            .or_insert((chunk.start, chunk.duration, 0));
                    assert_eq!(seen.0, chunk.start, "{name} window {first}: {at:?} moved");
                    assert!(chunk.duration <= seen.1, "{name} window {first}: {at:?}");
                    if chunk.duration < seen.1 {
                        seen.1 = chunk.duration;
                        seen.2 += 1;
                    }
                    assert!(seen.2 <= 1, "{name} window {first}: {at:?} shortened twice");
                    let response =
                        fragment_request(&origin, stream.key, stream.bitrate, chunk.start);
                    let bytes = fragment_bytes(response);
                    let tfxd = isobmff::smooth::fragment_tfxd(&bytes).expect("a tfxd");
                    assert_eq!(tfxd.fragment_absolute_time(), chunk.start, "{name} {at:?}");
                }
            }
        }
    }

    #[test]
    fn a_chunk_keeps_its_start_and_only_ever_gets_shorter_once() {
        const BOTH: &[Outage] = &[outage(510, 6, true, true)];
        const SOUND: &[Outage] = &[outage(510, 6, false, true)];
        const PICTURES: &[Outage] = &[outage(510, 6, true, false)];
        const SHORT: &[Outage] = &[outage(510, 1, true, true)];
        const HALF: &[Outage] = &[outage(510, 1, true, false)];
        const TWICE: &[Outage] = &[outage(300, 6, true, true), outage(900, 3, false, true)];
        const LONG: &[Outage] = &[outage(300, 500, true, true)];
        let sources = [
            source("both lost", 90_000, 3_000, 48_000, BOTH, None),
            source("sound lost", 90_000, 3_000, 48_000, SOUND, None),
            source("pictures lost", 90_000, 3_000, 48_000, PICTURES, None),
            source("1.5 s", 90_000, 3_000, 48_000, SHORT, None),
            source("1 s of pictures", 90_000, 3_000, 48_000, HALF, None),
            source("two outages", 90_000, 3_000, 48_000, TWICE, None),
            source("500 s lost", 90_000, 3_000, 48_000, LONG, None),
            source("no loss 90000/48000", 90_000, 3_000, 48_000, &[], None),
            source("no loss 90000/44100", 90_000, 3_000, 44_100, &[], None),
            source("no loss 30000/1001", 30_000, 1_001, 48_000, &[], None),
            source("lost 30000/1001/44100", 30_000, 1_001, 44_100, BOTH, None),
            source("long picture", 90_000, 3_000, 48_000, &[], Some((400, 3))),
            source(
                "long picture, loss",
                30_000,
                1_001,
                44_100,
                SOUND,
                Some((200, 3)),
            ),
        ];
        let shaped_sources = [
            shaped("stated a frame too long", Shape::Overlap),
            shaped("60 ms jitter", Shape::Jitter),
            shaped(
                "clock back one frame",
                Shape::StepBack {
                    ticks: 3_000,
                    leaves_out: false,
                },
            ),
            shaped(
                "clock back 10 s",
                Shape::StepBack {
                    ticks: 900_000,
                    leaves_out: true,
                },
            ),
        ];
        for source in sources.iter().chain(&shaped_sources) {
            assert_chunks_keep_their_times(source);
        }
    }

    /// Publish one closed segment to the trunk, numbered in publication order.
    fn publish_segment(
        writer: &media_plane::trunk::SegmentWriter,
        segment: transmux::ll_hls::SegmentInfo,
        published: &mut u32,
        window: &mut Vec<(SegmentSeq, Bytes)>,
    ) {
        let bytes = segment.bytes.clone();
        writer
            .publish_segment(SegmentEntry::new(
                segment.bytes,
                SegmentSeq::new(*published + 1),
                SEGMENT_DURATION,
                Instant::from_nanos(u64::from(*published) * SEGMENT_NANOS),
                false,
            ))
            .expect("publish segment");
        window.push((SegmentSeq::new(*published + 1), Bytes::from(bytes)));
        *published += 1;
    }

    /// The manifest a fresh origin renders for `route`.
    fn manifest(route: &Route) -> SmoothManifest {
        let origin = origin(route);
        let response = origin.manifest(
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        );
        match response {
            EgressResponse::Ready { body, .. } => {
                SmoothManifest::parse(&body, test_harness::limits::smooth_limits())
                    .expect("manifest parses")
            }
            other => panic!("expected a rendered manifest, got {other:?}"),
        }
    }

    /// An origin over `route` with its init segment stored.
    fn origin(route: &Route) -> SmoothOrigin {
        let origin = SmoothOrigin::new(SmoothOriginConfig::new(
            Arc::clone(&route.trunk),
            Arc::new(route.published()),
            Arc::new({
                let specs = route.specs();
                move || specs.clone()
            }),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        origin.set_init(route.init.clone());
        origin
    }

    /// The advertised streams' keys, in manifest order.
    fn keys(route: &Route) -> Vec<StreamKey> {
        let origin = origin(route);
        origin
            .fragments()
            .expect("fragments")
            .iter()
            .fold(Vec::new(), |mut acc, fragment| {
                if !acc.contains(&fragment.stream) {
                    acc.push(fragment.stream);
                }
                acc
            })
    }

    /// An empty trunk answers `Await` until the caller's policy expires, then
    /// `NotFound` — never a fabricated manifest.
    #[test]
    fn an_empty_origin_waits_then_gives_up() {
        let origin = SmoothOrigin::new(SmoothOriginConfig::new(
            trunk(),
            Arc::new(Vec::new),
            Arc::new(Vec::new),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        // The policy's deadline is at the tenth microsecond: an origin asked at microsecond
        // zero still has time to wait, the one asked at the deadline has given up. A nanosecond
        // reading would truncate both instants onto microsecond zero.
        let policy = AwaitPolicy::new(Instant::from_micros(10));
        assert!(matches!(
            origin.manifest(Instant::from_micros(0), policy),
            EgressResponse::Await { .. }
        ));
        assert!(matches!(
            origin.manifest(Instant::from_micros(10), policy),
            EgressResponse::NotFound
        ));
    }

    /// Byte-for-byte golden: the rendered live Manifest equals the file in
    /// `fixtures/golden/smooth/`, which `multimux` recorded from the live
    /// output `origin/main` hand-wrote before this engine existed (see that
    /// directory's `PROVENANCE.md`). The window is that test's own: a
    /// H.264 1280x720 + AAC-LC 48 kHz stereo track pair over three and five
    /// chunks.
    ///
    /// The golden is compared as a `(name, value)` map of bytes per element
    /// (a multi-line `Prop` per line):
    ///
    /// 1. `(element, Some(attribute name), value)` for every attribute, in
    ///    document order;
    /// 2. `(element, None, text)` for every leaf element carrying text
    ///    (`Prop`), in document order;
    /// 3. `("", None, line)` for every non-blank line outside a `Prop`.
    ///
    /// The first two sequences must be **identical** to the golden's: not a
    /// single attribute value or name may change. The third compares the
    /// document's structure and every literal line (the XML declaration, each
    /// indented open/empty/close tag) but normalises a `Prop` to a single line
    /// and treats an escaped character (`&`, `<`, `>`, `"`, `\'`) as equal to
    /// the character it stands for — `broadcast-smooth`'s writer chooses
    /// those spellings, and the round-trip test
    /// ([`the_rendered_manifest_round_trips`]) pins them instead.
    #[test]
    fn render_manifest_matches_golden() {
        fn chunks(count: u64, duration: u64) -> Vec<ChunkTiming> {
            (0..count)
                .map(|i| ChunkTiming {
                    sequence: SegmentSeq::new(u32::try_from(i + 1).expect("sequence fits")),
                    start: i * duration,
                    duration,
                })
                .collect()
        }
        // `SmoothCodec` is `#[non_exhaustive]`: build the two tracks the
        // golden records through the real resolver, which is also what keeps
        // the test honest about where each manifest value comes from.
        let video = resolve_codec(&CodecConfig::Avc {
            config: avc_config_from_sprop(GOLDEN_SPROP).expect("valid sprop"),
            width: 1280,
            height: 720,
        })
        .expect("AVC resolves");
        let audio = resolve_codec(&CodecConfig::Aac {
            esds: esds(Some(ASC_48K_STEREO.to_vec())),
            sample_rate: SAMPLE_RATE,
            channel_count: CHANNELS,
            sample_size: AAC_BITS_PER_SAMPLE,
        })
        .expect("AAC resolves");
        let layouts = [
            (
                "video-audio",
                Plan {
                    manifest: String::new(),
                    streams: vec![
                        StreamPlan {
                            key: StreamKey {
                                kind: SmoothStreamType::Video,
                                ordinal: 1,
                            },
                            bitrate: test_bitrate_estimate().advertised(&video),
                            codec: video,
                            interleaved_ordinal: 1,
                            chunks: chunks(3, 20_000_000),
                        },
                        StreamPlan {
                            key: StreamKey {
                                kind: SmoothStreamType::Audio,
                                ordinal: 1,
                            },
                            bitrate: test_bitrate_estimate().advertised(&audio),
                            codec: audio,
                            interleaved_ordinal: 2,
                            chunks: chunks(5, 21_333_333),
                        },
                    ],
                },
            ),
            (
                "empty",
                Plan {
                    manifest: String::new(),
                    streams: Vec::new(),
                },
            ),
        ];
        for (name, layout) in layouts {
            let actual = layout.manifest().to_xml().expect("manifest renders");
            let file = format!("smooth-{name}.xml");
            let path = test_fixtures::path(&format!("golden/smooth/{file}"));
            let expected = std::fs::read_to_string(&path).expect("read golden");
            assert_manifest_matches(&actual, &expected, &file);
        }
    }

    /// One parsed manifest: its elements and attributes in document order.
    struct ManifestDocument {
        elements: Vec<(String, Option<String>, String)>,
    }

    /// Parse `xml` into [`ManifestDocument`], requiring it to be well formed.
    fn parse_manifest(xml: &str) -> ManifestDocument {
        use quick_xml::XmlVersion;
        use quick_xml::events::Event;
        use quick_xml::reader::Reader;

        let mut reader = Reader::from_str(xml);
        let mut elements: Vec<(String, Option<String>, String)> = Vec::new();
        loop {
            match reader.read_event().expect("well-formed manifest") {
                Event::Start(e) | Event::Empty(e) => {
                    let name = e.name().into_inner().to_string();
                    for attribute in e.attributes() {
                        let attribute = attribute.expect("attribute");
                        elements.push((
                            name.clone(),
                            Some(attribute.key.into_inner().to_string()),
                            attribute
                                .normalized_value(XmlVersion::Implicit1_0)
                                .expect("attribute value")
                                .into_owned(),
                        ));
                    }
                }
                Event::Text(e) => {
                    let text = e.into_inner();
                    if !text.trim().is_empty() {
                        elements.push(("Prop".to_string(), None, text.trim().to_string()));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        ManifestDocument { elements }
    }

    /// A value the golden records and the value this origin produces for the
    /// same attribute, with the reason the difference is intended. Every
    /// `QualityLevel` attribute is scoped to its stream.
    struct GoldenDifference {
        element: &'static str,
        attribute: &'static str,
        stream: Option<&'static str>,
        /// The golden's value, or `None` when the golden does not record this
        /// attribute for that stream at all.
        golden: Option<&'static str>,
        /// This origin's value, or `None` when it does not emit it.
        ours: Option<&'static str>,
        reason: &'static str,
    }

    /// Every intended difference between this origin's live Manifest and the
    /// golden `origin/main` recorded. Nothing else may differ, and nothing the
    /// golden records may be absent.
    const GOLDEN_DIFFERENCES: &[GoldenDifference] = &[
        GoldenDifference {
            element: "SmoothStreamingMedia",
            attribute: "IsLive",
            stream: None,
            golden: Some("true"),
            ours: Some("TRUE"),
            reason: "broadcast-smooth's writer spells IsLive=\"TRUE\", the value its own parser accepts",
        },
        GoldenDifference {
            element: "StreamIndex",
            attribute: "Subtype",
            stream: Some("video"),
            golden: Some(""),
            ours: None,
            reason: "the old writer always emitted Subtype=\"\"; broadcast-smooth emits it only where MS-SSTR requires it (a text stream)",
        },
        GoldenDifference {
            element: "StreamIndex",
            attribute: "Subtype",
            stream: Some("audio"),
            golden: Some(""),
            ours: None,
            reason: "as for video: MS-SSTR §2.2.2.3 makes Subtype a text-stream attribute",
        },
        GoldenDifference {
            element: "QualityLevel",
            attribute: "Bitrate",
            stream: Some("video"),
            golden: Some("2500000"),
            ours: Some("3686400"),
            reason: "a live window has no per-track byte count, so the origin advertises a resolution-scaled estimate (width x height x 4 bits/pixel), clamped 0.5-20 Mbps; the old output estimated from the same geometry with different constants",
        },
        GoldenDifference {
            element: "QualityLevel",
            attribute: "Bitrate",
            stream: Some("audio"),
            golden: Some("128000"),
            ours: Some("320000"),
            reason: "same estimate: sampling_rate x channels x 16 bits (48 kHz x 2 x 16 = 1.536 Mbps) clamped to 320 kbps, the band's ceiling",
        },
        GoldenDifference {
            element: "QualityLevel",
            attribute: "CodecPrivateData",
            stream: Some("video"),
            golden: Some("00000001674D401F0000000168EE3C80"),
            ours: Some("000000016742C01FF402802DC0800000000168EE3C80"),
            reason: "the golden's SPS is a truncated 4-byte placeholder that decodes to no geometry; the origin's Annex-B bytes and its 1280x720 geometry both come from the real SPS at GOLDEN_SPROP",
        },
    ];

    /// Assert `actual` matches `expected` — see [`render_manifest_matches_golden`]
    /// for exactly what is and is not compared.
    fn assert_manifest_matches(actual: &str, expected: &str, file: &str) {
        let got = parse_manifest(actual);
        let want = parse_manifest(expected);
        let intended = |element: &str, attribute: &str, stream: Option<&str>| {
            GOLDEN_DIFFERENCES
                .iter()
                .find(|d| d.element == element && d.attribute == attribute && d.stream == stream)
        };
        /// One attribute occurrence, with the stream-kind segment it sits in
        /// (a `c@n` repeats per chunk, `Index` per stream, so occurrences are
        /// matched per segment rather than by value).
        type Slot<'a> = (&'a str, &'a str, Option<&'a str>);

        fn slots<'a>(
            doc: &'a ManifestDocument,
            skip: &dyn Fn(&str, &str, Option<&str>) -> bool,
        ) -> Vec<Slot<'a>> {
            let mut kind = None;
            doc.elements
                .iter()
                .filter_map(|(element, attribute, value)| {
                    let attribute = attribute.as_deref()?;
                    let mut stream = kind.filter(|k| *k != "other");
                    if element == "StreamIndex" && attribute == "Type" {
                        kind = match value.as_str() {
                            "video" => Some("video"),
                            "audio" => Some("audio"),
                            _ => Some("other"),
                        };
                        stream = None;
                    }
                    if skip(element, attribute, stream) {
                        return None;
                    }
                    Some((element.as_str(), attribute, stream))
                })
                .collect()
        }
        fn dropped_values(doc: &ManifestDocument) -> Vec<&str> {
            let mut kind: Option<&'static str> = None;
            let mut out: Vec<&str> = Vec::new();
            for (element, attribute, value) in &doc.elements {
                let Some(attribute) = attribute.as_deref() else {
                    continue;
                };
                let stream = kind.filter(|k| *k != "other");
                if element == "StreamIndex" && attribute == "Type" {
                    kind = match value.as_str() {
                        "video" => Some("video"),
                        "audio" => Some("audio"),
                        _ => Some("other"),
                    };
                    out.push(value.as_str());
                    continue;
                }
                let dropped = element == "StreamIndex"
                    && GOLDEN_DIFFERENCES.iter().any(|d| {
                        d.element == element.as_str()
                            && d.attribute == attribute
                            && d.stream == stream
                            && d.ours.is_none()
                    });
                if !dropped {
                    out.push(value.as_str());
                }
            }
            out
        }
        fn values(doc: &ManifestDocument) -> Vec<&str> {
            doc.elements
                .iter()
                .filter_map(|(_, attribute, value)| attribute.as_deref().map(|_| value.as_str()))
                .collect()
        }

        let dropped = |element: &str, attribute: &str, stream: Option<&str>| {
            GOLDEN_DIFFERENCES.iter().any(|d| {
                d.element == element
                    && d.attribute == attribute
                    && d.stream == stream
                    && d.ours.is_none()
            })
        };
        let ours_slots = slots(&got, &|_, _, _| false);
        let wanted_slots = slots(&want, &dropped);
        assert_eq!(
            ours_slots, wanted_slots,
            "{file}: the sequence of (element, attribute, stream) differs"
        );

        let wanted_values = dropped_values(&want);
        let ours_values = values(&got);
        assert_eq!(
            ours_values.len(),
            wanted_values.len(),
            "{file}: value count"
        );

        let mut differences: Vec<String> = Vec::new();
        for ((slot, got_value), want_value) in
            ours_slots.iter().zip(&ours_values).zip(&wanted_values)
        {
            let (element, attribute, stream) = *slot;
            match intended(element, attribute, stream) {
                Some(difference) => {
                    assert_eq!(
                        difference.golden,
                        Some(*want_value),
                        "{file}: the recorded golden value of {element}@{attribute} is stale"
                    );
                    if Some(*got_value) != difference.ours {
                        differences.push(format!(
                            "{element}@{attribute} ({stream:?}): golden {want_value:?}, ours {got_value:?}, intended {:?} ({})",
                            difference.ours, difference.reason
                        ));
                    }
                }
                None => {
                    if got_value != want_value {
                        differences.push(format!(
                            "{element}@{attribute}: golden {want_value:?}, ours {got_value:?}"
                        ));
                    }
                }
            }
        }
        assert!(
            differences.is_empty(),
            "{file}: {differences:#?}\nintended differences:\n{}",
            GOLDEN_DIFFERENCES
                .iter()
                .map(|d| format!(
                    "  {}.{} ({:?}): golden {:?} -> ours {:?} — {}",
                    d.element, d.attribute, d.stream, d.golden, d.ours, d.reason
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );

        // Every attribute the live Manifest emits is one the golden records:
        // nothing is invented.
        for (element, attribute, _) in &got.elements {
            let Some(attribute) = attribute else {
                continue;
            };
            assert!(
                want.elements
                    .iter()
                    .any(|(w, a, _)| w == element && a.as_deref() == Some(attribute.as_str())),
                "{file}: ours emits ({element}, {attribute}), which the golden does not record"
            );
        }

        // Text elements, verbatim.
        let props = |doc: &ManifestDocument| -> Vec<(String, Option<String>, String)> {
            doc.elements
                .iter()
                .filter(|(name, attribute, _)| name == "Prop" && attribute.is_none())
                .cloned()
                .collect()
        };
        assert_eq!(props(&got), props(&want), "{file}: text elements");

        // Every literal line, in order. A line that differs may differ only
        // in its attributes: its element name must be the same.
        let lines = |xml: &str| -> Vec<String> {
            xml.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| match line.strip_prefix("<Prop>") {
                    Some(_) => "<Prop>".to_string(),
                    None => line.to_string(),
                })
                .collect()
        };
        let ours = lines(actual);
        let theirs = lines(expected);
        assert_eq!(ours.len(), theirs.len(), "{file}: line count");
        for (number, (ours, theirs)) in ours.iter().zip(&theirs).enumerate() {
            if ours == theirs {
                continue;
            }
            let element = |line: &str| line.split_whitespace().next().unwrap_or("").to_string();
            assert_eq!(
                element(ours),
                element(theirs),
                "{file}: line {number} differs beyond its attributes"
            );
        }
    }

    /// The manifest is the live model's own document: one `StreamIndex` per
    /// track, each with its own chunk timeline, and a duration covering the
    /// window.
    #[test]
    fn the_manifest_describes_every_track() {
        let route = publish(vec![video_spec(), audio_spec(2)]);
        let manifest = manifest(&route);
        assert!(manifest.is_live);
        assert_eq!(
            u64::from(manifest.timescale),
            broadcast_smooth::SMOOTH_TIMESCALE
        );
        let kinds: Vec<StreamType> = manifest.streams.iter().map(|s| s.stream_type).collect();
        assert_eq!(kinds, vec![StreamType::Video, StreamType::Audio]);
        for stream in &manifest.streams {
            let chunks = stream
                .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
                .expect("chunks");
            assert_eq!(chunks.len(), SEGMENTS as usize);
            assert!(chunks.iter().all(|(_, d)| *d > 0));
        }
        let duration = manifest.duration.expect("duration");
        assert!(duration > 0, "{duration}");
        assert_eq!(manifest.dvr_window_length, Some(duration));
    }

    /// Two AAC tracks are two streams: distinct `Name` and `Url`, the second
    /// named `audio_2` (MS-SSTR §2.2.2.3).
    #[test]
    fn two_tracks_of_one_kind_get_distinct_names_and_urls() {
        let route = publish(vec![audio_spec(1), audio_spec(2)]);
        let manifest = manifest(&route);
        assert_eq!(
            manifest.streams.len(),
            2,
            "both audio tracks are advertised"
        );
        let first = &manifest.streams[0];
        let second = &manifest.streams[1];
        assert_eq!(first.name, None, "the first stream of a kind is unnamed");
        assert_eq!(second.name.as_deref(), Some("audio_2"));
        assert_ne!(first.url, second.url);
        assert!(second.url.contains("Fragments(audio_2={start time})"));
        for stream in &manifest.streams {
            assert_eq!(stream.quality_levels, Some(STREAM_QUALITY_LEVELS));
        }
    }

    /// A fragment request for the second audio stream resolves to that
    /// stream's own fragment, whose `tfxd` is the `c@t` the manifest gives it.
    #[test]
    fn the_second_stream_serves_its_own_fragments() {
        let route = publish(vec![audio_spec(1), audio_spec(2)]);
        let origin = origin(&route);
        let manifest = manifest(&route);
        let second = &manifest.streams[1];
        let url = second.resolve_fragment_url(&second.qualities[0], 0);
        let path = format!("/cam/{url}");
        let request = SmoothRequest::parse(&path, &keys(&route))
            .unwrap_or_else(|| panic!("request parses: {path} from {:?}", keys(&route)));
        let response = origin.resolve(
            request,
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        );
        let EgressResponse::Ready {
            body: SmoothBody::Fragment(bytes),
            ..
        } = response
        else {
            panic!("expected fragment bytes from {path}, got {response:?}");
        };
        let tfxd = fragment_tfxd(&bytes).expect("fragment carries a tfxd");
        assert_eq!(tfxd.fragment_absolute_time(), 0);
        assert!(tfxd.fragment_duration() > 0);
    }

    /// An AAC track whose `esds` carries no DecoderSpecificInfo has no
    /// `CodecPrivateData` a client could initialise from, so the manifest is
    /// refused rather than advertising an empty value.
    #[test]
    fn aac_without_decoder_specific_info_is_refused() {
        let mut spec = audio_spec(2);
        spec.config = CodecConfig::Aac {
            esds: esds(None),
            sample_rate: SAMPLE_RATE,
            channel_count: CHANNELS,
            sample_size: AAC_BITS_PER_SAMPLE,
        };
        let route = publish(vec![video_spec(), spec]);
        let origin = origin(&route);
        let response = origin.manifest(
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        );
        assert!(
            matches!(response, EgressResponse::BadRequest { .. }),
            "expected a refusal, got {response:?}"
        );
    }

    /// Video geometry comes from the SPS, not from a `CodecConfig` that
    /// reports none (RTSP/WHEP ingest builds it with width and height `0`).
    #[test]
    fn video_geometry_comes_from_the_sps() {
        let route = publish(vec![video_spec()]);
        let manifest = manifest(&route);
        let level = &manifest.streams[0].qualities[0];
        assert_eq!(level.width, Some(SPROP_WIDTH));
        assert_eq!(level.height, Some(SPROP_HEIGHT));
        assert_eq!(level.four_cc, broadcast_smooth::FourCc::H264.name());
        assert!(!level.codec_private_data.is_empty());
    }

    /// AAC's `SamplingRate` is the AudioSpecificConfig's own effective rate.
    #[test]
    fn aac_advertises_its_audio_specific_config() {
        let route = publish(vec![audio_spec(1)]);
        let manifest = manifest(&route);
        let level = &manifest.streams[0].qualities[0];
        assert_eq!(level.sampling_rate, Some(SAMPLE_RATE));
        assert_eq!(level.channels, Some(CHANNELS));
        assert_eq!(level.audio_tag, Some(AUDIO_TAG_AAC));
        let asc = <AudioSpecificConfig as broadcast_core::Parse>::parse(&ASC_48K_STEREO)
            .expect("asc parses");
        assert_eq!(asc.effective_sampling_frequency(), Some(SAMPLE_RATE));
        assert_eq!(level.codec_private_data, ASC_48K_STEREO.to_vec());
    }

    /// A subtitle track is advertised as a `text` stream with the required
    /// `Subtype="SUBT"` and its sample-entry FourCC.
    #[test]
    fn a_subtitle_track_is_advertised() {
        let route = publish(vec![video_spec(), subtitle_spec(2)]);
        let manifest = manifest(&route);
        let text = manifest
            .streams
            .iter()
            .find(|s| s.stream_type == StreamType::Text)
            .expect("the subtitle track is advertised");
        assert_eq!(text.subtype.as_deref(), Some(SUBTYPE_SUBT));
        assert_eq!(
            text.qualities[0].four_cc,
            broadcast_smooth::FourCc::Stpp.name()
        );
        assert!(
            !text
                .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
                .expect("chunks")
                .is_empty()
        );
    }

    /// The manifest round-trips through the parser byte-for-byte, so what a
    /// client reads is what `broadcast-smooth` wrote.
    #[test]
    fn the_rendered_manifest_round_trips() {
        let route = publish(vec![video_spec(), audio_spec(2)]);
        let origin = origin(&route);
        let EgressResponse::Ready { body, .. } = origin.manifest(
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        ) else {
            panic!("manifest renders");
        };
        let parsed = SmoothManifest::parse(&body, test_harness::limits::smooth_limits())
            .expect("manifest parses");
        assert_eq!(parsed.to_xml().expect("manifest renders"), body);
    }

    /// A fragment path names its stream by the manifest's own `Name`
    /// (`TYPE` for the first, `TYPE_N` for the rest); an unknown one, a
    /// malformed one and a manifest name all parse as expected.
    #[test]
    fn requests_parse_from_their_paths() {
        let kinds = [
            StreamKey {
                kind: SmoothStreamType::Video,
                ordinal: 1,
            },
            StreamKey {
                kind: SmoothStreamType::Audio,
                ordinal: 2,
            },
        ];
        assert_eq!(
            SmoothRequest::parse("/cam/Manifest", &kinds),
            Some(SmoothRequest::Manifest)
        );
        assert_eq!(
            SmoothRequest::parse(
                "/cam/QualityLevels(128000)/Fragments(audio_2=21333333)",
                &kinds
            ),
            Some(SmoothRequest::Fragment {
                stream: kinds[1],
                bitrate: 128_000,
                start: 21_333_333,
            })
        );
        assert_eq!(
            SmoothRequest::parse("QualityLevels(2500000)/Fragments(video=0)", &kinds),
            Some(SmoothRequest::Fragment {
                stream: kinds[0],
                bitrate: 2_500_000,
                start: 0,
            })
        );
        assert_eq!(SmoothRequest::parse("/cam/nope", &kinds), None);
        for alias in [
            "QualityLevels(+2500000)/Fragments(video=0)",
            "QualityLevels(02500000)/Fragments(video=0)",
            "QualityLevels(2500000)/Fragments(video=+0)",
            "QualityLevels(2500000)/Fragments(video=00)",
        ] {
            assert_eq!(SmoothRequest::parse(alias, &kinds), None, "{alias}");
        }
        assert_eq!(
            SmoothRequest::parse("/cam/QualityLevels(1)/Fragments(text=0)", &kinds),
            None,
            "a kind the manifest does not advertise is not a request"
        );
    }

    /// A fragment start outside the window the manifest describes is
    /// `NotFound`, never a fragment assembled from a neighbouring chunk and
    /// never an arithmetic panic: one tick before the first chunk and one tick
    /// after the end of the last are both outside, and so is the largest
    /// representable start.
    #[test]
    fn a_fragment_outside_the_window_is_not_found() {
        let route = publish(vec![audio_spec(1)]);
        let origin = origin(&route);
        let manifest = manifest(&route);
        let stream = &manifest.streams[0];
        let bitrate = stream.qualities[0].bitrate;
        let chunks = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("chunks");
        let first = chunks.first().expect("a first chunk").0;
        let (last_start, stated_duration) = chunks.last().copied().expect("a last chunk");
        let end = last_start
            .checked_add(stated_duration)
            .expect("the end fits");
        for start in [first.checked_sub(1), Some(end), Some(u64::MAX)]
            .into_iter()
            .flatten()
        {
            let request = SmoothRequest::Fragment {
                stream: keys(&route)[0],
                bitrate,
                start,
            };
            let response = origin.resolve(
                request,
                Instant::from_nanos(0),
                AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
            );
            assert_eq!(
                response,
                EgressResponse::NotFound,
                "start {start} is outside the window"
            );
        }
        for (start, _) in &chunks {
            let request = SmoothRequest::Fragment {
                stream: keys(&route)[0],
                bitrate,
                start: *start,
            };
            assert!(
                matches!(
                    origin.resolve(
                        request,
                        Instant::from_nanos(0),
                        AwaitPolicy::new(Instant::from_nanos(u64::MAX))
                    ),
                    EgressResponse::Ready { .. }
                ),
                "the window holds a chunk starting at {start}"
            );
        }
    }

    /// A window with no chunk at all holds no start, whatever the value, and
    /// the bounds comparison never wraps for a chunk whose end is not
    /// representable.
    #[test]
    fn the_window_bounds_are_checked() {
        let codec = resolve_codec(&CodecConfig::Aac {
            esds: esds(Some(ASC_48K_STEREO.to_vec())),
            sample_rate: SAMPLE_RATE,
            channel_count: CHANNELS,
            sample_size: AAC_BITS_PER_SAMPLE,
        })
        .expect("AAC resolves");
        let key = StreamKey {
            kind: SmoothStreamType::Audio,
            ordinal: 1,
        };
        let empty = StreamPlan {
            key,
            bitrate: test_bitrate_estimate().advertised(&codec),
            codec: codec.clone(),
            interleaved_ordinal: 1,
            chunks: Vec::new(),
        };
        assert!(!window_holds(&empty, 0));
        let window = StreamPlan {
            key,
            bitrate: test_bitrate_estimate().advertised(&codec),
            codec: codec.clone(),
            interleaved_ordinal: 1,
            chunks: vec![
                ChunkTiming {
                    sequence: SegmentSeq::new(1),
                    start: 100,
                    duration: 50,
                },
                ChunkTiming {
                    sequence: SegmentSeq::new(2),
                    start: 200,
                    duration: 100,
                },
            ],
        };
        assert!(window_holds(&window, 100));
        assert!(window_holds(&window, 299));
        assert!(!window_holds(&window, 99));
        assert!(!window_holds(&window, 300));
        let huge = StreamPlan {
            key,
            bitrate: test_bitrate_estimate().advertised(&codec),
            codec,
            interleaved_ordinal: 1,
            chunks: vec![ChunkTiming {
                sequence: SegmentSeq::new(1),
                start: u64::MAX,
                duration: 1,
            }],
        };
        assert!(window_holds(&huge, u64::MAX));
        assert!(!window_holds(&huge, u64::MAX - 1));
    }

    /// A start inside the window's span but not on an advertised `c@t` (a
    /// tick between two chunks) is a fragment the window does not hold, so it
    /// is `NotFound` — never a fragment assembled from a neighbouring chunk.
    #[test]
    fn a_start_between_chunks_is_not_found() {
        let route = publish(vec![audio_spec(1)]);
        let origin = origin(&route);
        let manifest = manifest(&route);
        let stream = &manifest.streams[0];
        let bitrate = stream.qualities[0].bitrate;
        let chunks = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("chunks");
        let (first, _) = chunks.first().copied().expect("a first chunk");
        let (second, duration) = chunks.get(1).copied().expect("a second chunk");
        let between = [
            first.checked_add(1).expect("a tick after the first chunk"),
            second
                .checked_add(duration.checked_div(2).unwrap_or(0))
                .expect("mid-way through the last chunk"),
        ];
        for start in between {
            let request = SmoothRequest::Fragment {
                stream: keys(&route)[0],
                bitrate,
                start,
            };
            assert_eq!(
                origin.resolve(
                    request,
                    Instant::from_nanos(0),
                    AwaitPolicy::new(Instant::from_nanos(u64::MAX))
                ),
                EgressResponse::NotFound,
                "no chunk starts at {start}"
            );
        }
    }

    /// A stream key's name and URL template agree: the template's `Fragments`
    /// token carries exactly the name the `c` timeline is advertised under.
    #[test]
    fn a_stream_keys_url_carries_its_name() {
        let first = StreamKey {
            kind: SmoothStreamType::Video,
            ordinal: 1,
        };
        let second = StreamKey {
            kind: SmoothStreamType::Video,
            ordinal: 2,
        };
        assert_eq!(first.name(), "video");
        assert_eq!(second.name(), "video_2");
        assert!(
            second
                .url_template()
                .contains("Fragments(video_2={start time})")
        );
        assert_eq!(
            first.url_template(),
            "QualityLevels({bitrate})/Fragments(video={start time})"
        );
    }

    /// The origin is shared across threads by its host, so the cache it holds
    /// must not take that away.
    #[test]
    fn the_origin_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SmoothOrigin>();
    }

    type Window = Vec<(SegmentSeq, Bytes)>;

    /// An origin whose window the test moves by publishing segments, and the
    /// handle it moves it with.
    fn sliding(route: &Route, initial: usize) -> (SmoothOrigin, Arc<Mutex<Window>>) {
        let window = Arc::new(Mutex::new(route.published[..initial].to_vec()));
        let shared = Arc::clone(&window);
        let specs = route.specs();
        let origin = SmoothOrigin::new(SmoothOriginConfig::new(
            Arc::clone(&route.trunk),
            Arc::new(move || locked(&shared).clone()),
            Arc::new(move || specs.clone()),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        origin.set_init(route.init.clone());
        (origin, window)
    }

    fn render(origin: &SmoothOrigin) -> EgressResponse<String> {
        origin.manifest(
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        )
    }

    fn builds(origin: &SmoothOrigin) -> usize {
        origin.plan_builds.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// N requests over one window build the plan once; publishing a segment
    /// changes the window and the next request builds it again, once.
    #[test]
    fn the_plan_is_built_once_per_window() {
        let route = publish(vec![video_spec()]);
        let (origin, window) = sliding(&route, 1);
        let keys = origin.stream_keys();
        assert_eq!(keys.len(), 1);
        let first = render(&origin);
        for _ in 0..REQUESTS {
            assert_eq!(render(&origin), first);
            origin.fragments().expect("fragments");
            origin.stream_keys();
        }
        assert_eq!(builds(&origin), 1);

        locked(&window).push(route.published[1].clone());
        let second = render(&origin);
        assert_ne!(second, first);
        for _ in 0..REQUESTS {
            assert_eq!(render(&origin), second);
        }
        assert_eq!(builds(&origin), 2);
    }

    /// A new init segment invalidates the plan; storing the one already held
    /// does not.
    #[test]
    fn only_a_changed_init_segment_rebuilds_the_plan() {
        let route = publish(vec![video_spec()]);
        let (origin, _window) = sliding(&route, 1);
        render(&origin);
        origin.set_init(route.init.clone());
        render(&origin);
        assert_eq!(builds(&origin), 1);
        let mut changed = route.init.clone();
        changed.push(0);
        origin.set_init(changed);
        render(&origin);
        assert_eq!(builds(&origin), 2);
    }

    /// A fragment requested repeatedly is packaged once; one that left the
    /// window is dropped from the cache when the plan is rebuilt.
    #[test]
    fn a_fragment_is_packaged_once_and_evicted_with_its_segment() {
        let route = publish(vec![video_spec()]);
        let (origin, window) = sliding(&route, 2);
        let stream = origin.stream_keys()[0];
        let chunks = origin.fragments().expect("fragments");
        let bitrate = origin.snapshot().ok().expect("a snapshot").plan.streams[0].bitrate;
        let fetch = |start: u64| {
            origin.resolve(
                SmoothRequest::Fragment {
                    stream,
                    bitrate,
                    start,
                },
                Instant::from_nanos(0),
                AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
            )
        };
        let first = fetch(chunks[0].start);
        for _ in 0..REQUESTS {
            assert_eq!(fetch(chunks[0].start), first);
        }
        assert_eq!(
            origin
                .fragment_builds
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(matches!(first, EgressResponse::Ready { .. }));
        fetch(chunks[1].start);
        assert_eq!(locked(&origin.fragments).len(), 2);

        let kept = locked(&window).split_off(1);
        *locked(&window) = kept;
        render(&origin);
        assert!(locked(&origin.fragments).len() <= 1);
    }

    /// A track-set change with no new segment yields a new Manifest.
    #[test]
    fn a_track_change_without_a_new_segment_rebuilds_the_plan() {
        let route = publish(vec![video_spec(), audio_spec(2)]);
        let current = Arc::new(Mutex::new(vec![route.specs()[0].clone()]));
        let shared = Arc::clone(&current);
        let origin = SmoothOrigin::new(SmoothOriginConfig::new(
            Arc::clone(&route.trunk),
            Arc::new(route.published()),
            Arc::new(move || locked(&shared).clone()),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        origin.set_init(route.init.clone());
        let video_only = render(&origin);
        assert_eq!(render(&origin), video_only);
        assert_eq!(builds(&origin), 1);

        *locked(&current) = route.specs();
        let both = render(&origin);
        assert_ne!(both, video_only);
        assert_eq!(builds(&origin), 2);
    }

    fn fragment_request(
        origin: &SmoothOrigin,
        stream: StreamKey,
        bitrate: u64,
        start: u64,
    ) -> EgressResponse<SmoothBody> {
        origin.resolve(
            SmoothRequest::Fragment {
                stream,
                bitrate,
                start,
            },
            Instant::from_nanos(0),
            AwaitPolicy::new(Instant::from_nanos(u64::MAX)),
        )
    }

    fn fragment_bytes(response: EgressResponse<SmoothBody>) -> Bytes {
        match response {
            EgressResponse::Ready {
                body: SmoothBody::Fragment(bytes),
                ..
            } => bytes,
            other => panic!("expected a fragment, got {other:?}"),
        }
    }

    /// The init accessor reports the stored segment, and nothing before one is
    /// stored.
    #[test]
    fn the_init_accessor_returns_the_stored_segment() {
        let route = publish(vec![video_spec()]);
        let origin = SmoothOrigin::new(SmoothOriginConfig::new(
            Arc::clone(&route.trunk),
            Arc::new(route.published()),
            Arc::new({
                let specs = route.specs();
                move || specs.clone()
            }),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        assert_eq!(origin.init(), None);
        origin.set_init(route.init.clone());
        assert_eq!(origin.init(), Some(Bytes::from(route.init.clone())));
    }

    /// A fragment is served only at the bitrate the manifest advertises for its
    /// stream, and the answer is immutable.
    #[test]
    fn the_callers_estimate_sets_the_advertised_bitrate() {
        let video = resolve_codec(&CodecConfig::Avc {
            config: avc_config_from_sprop(GOLDEN_SPROP).expect("valid sprop"),
            width: 1280,
            height: 720,
        })
        .expect("AVC resolves");
        let estimate = test_bitrate_estimate();
        assert_eq!(estimate.advertised(&video), 1280 * 720 * 4);
        let capped = BitrateEstimate {
            max_video_bps: 1_000_000,
            ..estimate
        };
        assert_eq!(capped.advertised(&video), 1_000_000);
        let floored = BitrateEstimate {
            min_video_bps: 9_000_000,
            ..estimate
        };
        assert_eq!(floored.advertised(&video), 9_000_000);
    }

    #[test]
    fn a_fragment_is_served_only_at_its_advertised_bitrate() {
        let route = publish(vec![audio_spec(1)]);
        let origin = origin(&route);
        let manifest = manifest(&route);
        let stream = &manifest.streams[0];
        let bitrate = stream.qualities[0].bitrate;
        let start = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("chunks")[0]
            .0;
        let key = keys(&route)[0];
        match fragment_request(&origin, key, bitrate, start) {
            EgressResponse::Ready {
                body: SmoothBody::Fragment(bytes),
                cache,
            } => {
                assert_eq!(cache, CachePolicy::Immutable);
                assert!(!bytes.is_empty());
            }
            other => panic!("expected a fragment, got {other:?}"),
        }
        assert_eq!(
            fragment_request(&origin, key, bitrate + 1, start),
            EgressResponse::NotFound
        );
    }

    /// A fragment is packaged from the segment its chunk's sequence names, not
    /// from a neighbouring segment of the same window.
    #[test]
    fn a_fragment_is_packaged_from_its_own_segment() {
        let route = publish(vec![video_spec()]);
        let (one, _) = sliding(&route, 1);
        let (two, _) = sliding(&route, 2);
        let stream = two.stream_keys()[0];
        let chunk = two.fragments().expect("fragments")[0];
        let bitrate = two.snapshot().ok().expect("a snapshot").plan.streams[0].bitrate;
        assert_eq!(
            fragment_bytes(fragment_request(&one, stream, bitrate, chunk.start)),
            fragment_bytes(fragment_request(&two, stream, bitrate, chunk.start))
        );
    }

    /// `FragmentKey::is_in` matches a fragment on kind, ordinal, start and
    /// segment sequence together.
    #[test]
    fn a_fragment_key_matches_only_its_own_plan_entry() {
        let route = publish(vec![video_spec()]);
        let (origin, _) = sliding(&route, 2);
        let plan = origin.snapshot().ok().expect("a snapshot").plan;
        let stream = plan.streams[0].key;
        let first = plan.streams[0].chunks[0].clone();
        let second = plan.streams[0].chunks[1].clone();
        let key = FragmentKey::new(stream, &first);
        assert!(key.is_in(&plan));
        assert!(
            !FragmentKey {
                kind: "audio",
                ..key
            }
            .is_in(&plan)
        );
        assert!(
            !FragmentKey {
                ordinal: key.ordinal + 1,
                ..key
            }
            .is_in(&plan)
        );
        assert!(
            !FragmentKey {
                start: key.start + 1,
                ..key
            }
            .is_in(&plan)
        );
        assert!(
            !FragmentKey {
                sequence: key.sequence + 1,
                ..key
            }
            .is_in(&plan)
        );
        assert!(
            !FragmentKey {
                start: first.start,
                sequence: second.sequence.value(),
                ..key
            }
            .is_in(&plan)
        );
    }

    /// A stream's interleaved ordinal is its track id, not one less.
    #[test]
    fn a_streams_interleaved_ordinal_follows_its_track_id() {
        let route = publish(vec![audio_spec(2)]);
        let (origin, _) = sliding(&route, 1);
        let plan = origin.snapshot().ok().expect("a snapshot").plan;
        assert_eq!(plan.streams[0].interleaved_ordinal, 2);
    }

    /// The prewarm contract: a never-requested fragment is cold, preparing it
    /// makes it warm, and an origin with nothing to warm reports warm.
    #[test]
    fn the_prewarm_contract_is_observed() {
        use media_plane::egress::ServedEgress;
        let route = publish(vec![video_spec()]);
        let (origin, _) = sliding(&route, 2);
        let stream = origin.stream_keys()[0];
        let chunk = origin.fragments().expect("fragments")[0];
        let bitrate = origin.snapshot().ok().expect("a snapshot").plan.streams[0].bitrate;
        let request = SmoothRequest::Fragment {
            stream,
            bitrate,
            start: chunk.start,
        };
        assert!(!ServedEgress::is_warm(&origin, &request));
        ServedEgress::prepare(&origin, request);
        assert!(ServedEgress::is_warm(&origin, &request));

        let cold = SmoothOrigin::new(SmoothOriginConfig::new(
            trunk(),
            Arc::new(route.published()),
            Arc::new(Vec::new),
            test_harness::isobmff_limits(),
            test_bitrate_estimate(),
        ));
        cold.set_init(route.init.clone());
        assert!(ServedEgress::is_warm(&cold, &request));
    }

    /// A fragment whose chunk is still in a rebuilt plan stays cached.
    #[test]
    fn a_fragment_in_the_rebuilt_plan_stays_cached() {
        let route = publish(vec![video_spec()]);
        let (origin, window) = sliding(&route, 1);
        let stream = origin.stream_keys()[0];
        let chunk = origin.fragments().expect("fragments")[0];
        let bitrate = origin.snapshot().ok().expect("a snapshot").plan.streams[0].bitrate;
        let first = fragment_request(&origin, stream, bitrate, chunk.start);
        assert!(matches!(first, EgressResponse::Ready { .. }));
        assert_eq!(locked(&origin.fragments).len(), 1);

        locked(&window).push(route.published[1].clone());
        render(&origin);
        assert_eq!(locked(&origin.fragments).len(), 1);
        let builds = origin
            .fragment_builds
            .load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            fragment_request(&origin, stream, bitrate, chunk.start),
            first
        );
        assert_eq!(
            origin
                .fragment_builds
                .load(std::sync::atomic::Ordering::SeqCst),
            builds
        );
    }
}
