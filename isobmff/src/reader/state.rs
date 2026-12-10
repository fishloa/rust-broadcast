use super::*;


/// Where a resynchronisation scan has reached.
///
/// After a top-level box declares a size the input cannot hold, the walk looks
/// forward for the next header it can validate: the damaged box's offset, the
/// next byte to examine, and the bound the caller set.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scan {
    pub(super)     damaged: u64,
    pub(super)     cursor: u64,
    pub(super)     limit: u64,
}

/// The outstanding byte demand.
#[derive(Debug, Clone, Copy)]
pub(super) enum Pending {
    Header(ByteRange),
    Ftyp(ByteRange),
    Moov(ByteRange),
    Moof(ByteRange),
    Index(ByteRange),
    Subsegment(ByteRange),
    MfraTrailer(ByteRange),
    Mfra(ByteRange),
    MfraForm(ByteRange),
    TopLevel(ByteRange),
    Scan(ByteRange),
    Imda { head: ByteRange, payload_end: u64 },
}

impl Pending {
    pub(super) fn range(&self) -> ByteRange {
        match self {
            Self::Header(range)
            | Self::Ftyp(range)
            | Self::Moov(range)
            | Self::Moof(range)
            | Self::Index(range)
            | Self::Subsegment(range)
            | Self::MfraTrailer(range)
            | Self::Mfra(range)
            | Self::MfraForm(range)
            | Self::Scan(range)
            | Self::TopLevel(range) => *range,
            Self::Imda { head, .. } => *head,
        }
    }
}

/// One track's cursor and the `moov` track index it was built from.
#[derive(Debug, Clone)]
pub(super) struct CursorSlot {
    pub(super)     track_index: usize,
    pub(super)     state: CursorState,
}

/// A raw `stsd` entry taken from the supplied `moov` bytes.
pub(super) struct RawEntry {
    pub(super)     fourcc: [u8; BOX_TYPE_SIZE],
    pub(super)     body: Vec<u8>,
    pub(super)     offset: u64,
}

/// One protected track's `tenc` defaults, resolved from the `sinf` of its
/// sample entry (Common Encryption, de facto), and the `seig` groups of its `stbl`
/// that replace them per run of samples.
#[derive(Debug, Clone)]
pub(super) struct TrackCrypto {
    pub(super)     tenc: Option<TrackEncryptionBox>,
    pub(super)     groups: Option<crate::seig::KeyGroups>,
}

impl TrackCrypto {
    /// The IV width of a sample no `seig` group covers: the `tenc` default,
    /// 0 for a track that states none (its keys all come from `seig` groups).
    pub(super) fn default_iv_size(&self) -> u8 {
        self.tenc
            .as_ref()
            .map_or(0, |tenc| tenc.default_per_sample_iv_size)
    }
}

/// The `moof` being read, with the `mdat` payload ranges its runs may address.
///
/// `mdats` starts with the payload of the `mdat` just before the `moof`
/// (seekable source only): `base_data_offset` is an absolute file offset
/// (ISO/IEC 14496-12:2026 §8.8.7), so a fragment may carry its data ahead of
/// itself. `preceding` counts those leading entries, so whether the
/// fragment's own following `mdat` has arrived stays a separate question.
#[derive(Debug)]
pub(super) struct FragmentState {
    pub(super)     offset: u64,
    pub(super)     range: ByteRange,
    pub(super)     moof: Option<MovieFragmentBox>,
    pub(super)     mdats: Vec<MdatRange>,
    pub(super)     preceding: usize,
    pub(super)     tried_preceding: bool,
    pub(super)     tried_mdats: usize,
    pub(super)     before: Vec<crate::box_support::OpaqueBox>,
    pub(super)     before_split: usize,
    pub(super)     layout: Option<crate::frag_layout::FragmentLayout>,
}

impl FragmentState {
    /// Whether an `mdat` after the `moof` has arrived.
    pub(super) fn has_following_mdat(&self) -> bool {
        self.mdats.len() > self.preceding
    }

    /// Whether an `mdat` has arrived since the runs were last tried, so a
    /// retry can resolve something it could not before.
    pub(super) fn has_new_mdat(&self) -> bool {
        self.has_following_mdat() && self.mdats.len() > self.tried_mdats
    }

    /// Whether the runs should be tried against the preceding `mdat` alone:
    /// once, before any following `mdat` arrives.
    pub(super) fn try_preceding(&mut self) -> bool {
        let first = self.preceding > 0 && !self.tried_preceding;
        self.tried_preceding = true;
        first
    }
}

/// A `sidx` found in the walk, with the byte offset its `first_offset` is
/// measured from (the first byte after the box, §8.14.3).
#[derive(Debug)]
pub(super) struct SegmentIndex {
    pub(super)     index: SegmentIndexBox,
    pub(super)     anchor: u64,
}

/// Where a fragmented seek is in its byte-driven search for an index.
#[derive(Debug, Clone, Copy)]
pub(super) enum SeekPhase {
    /// Walking headers for a `sidx` that precedes the fragments.
    Scanning,
    /// Waiting for the trailing `mfro` bytes at the end of the file.
    Trailer,
    /// Waiting for the `mfra` box the `mfro` pointed at.
    Mfra,
}

/// A seek that needs index bytes before it can move the walk.
#[derive(Debug, Clone, Copy)]
pub(super) struct SeekRequest {
    pub(super)     track: TrackId,
    pub(super)     decode_time: u64,
    pub(super)     phase: SeekPhase,
    /// A nested index is followed only to an offset at or past this one, so a
    /// reference loop cannot hold the walk.
    pub(super)     floor: u64,
    /// The end of the farthest-reaching index of the track seen so far: where
    /// the next index starts when a fragment is met inside the indexed span.
    pub(super)     resume: Option<u64>,
    /// The last reference of the latest index of the track seen: where the
    /// seek lands when the time lies past everything indexed.
    pub(super)     tail: Option<IndexEntry>,
    /// Take the last reference of an index the time lies past.
    pub(super)     clamp: bool,
}

/// One reference of a `sidx`: the box it names and whether that box is a
/// nested index (`reference_type` 1) rather than a `moof`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IndexEntry {
    pub(super)     offset: u64,
    pub(super)     nested: bool,
}

/// Where a time falls among one index's references.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Located {
    Covers(IndexEntry),
    Before(IndexEntry),
    After(IndexEntry),
    Empty,
}

/// One owned step of a resolved fragment, so handing it out does not keep the
/// reader borrowed.
#[derive(Debug)]
pub(super) enum FragmentStep {
    Fragment(FragmentInfo),
    Sample(SampleRef),
}

/// One fragment resolved against the `mdat` payloads located so far, before
/// the reader's per-track cursors are advanced.
#[derive(Debug)]
pub(super) struct ResolvedFragment {
    pub(super)     info: FragmentInfo,
    pub(super)     samples: Vec<SampleRef>,
    pub(super)     truncated: bool,
    /// A `senc` with multi-key entries matched neither key index width.
    pub(super)     key_index_width_unsettled: bool,
    /// Per track: the `moov` track index, the decode time after the fragment
    /// and the sample count after it.
    pub(super)     cursors: Vec<(usize, u64, u32)>,
    /// A `tfdt` that states a time before the track's running time: the
    /// track, the stated time and the running time.
    pub(super)     regressions: Vec<(TrackId, u64, u64)>,
    /// Tracks the `moof` carries more than one `traf` for.
    pub(super)     repeated: Vec<TrackId>,
}

/// What the walk does with a fragment whose runs do not all resolve inside the
/// `mdat` payloads located so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unresolved {
    /// A `mdat` later in the file may still hold the data: leave the fragment
    /// pending and keep walking.
    Keep,
    /// Nothing more can arrive for it, so the resolver's own error is the
    /// caller's.
    Fail,
}

/// A fragment whose samples are resolved and waiting to be handed out.
#[derive(Debug)]
pub(super) struct ReadyFragment {
    pub(super)     info: FragmentInfo,
    pub(super)     prelude: Vec<FragmentPrelude>,
    pub(super)     samples: Vec<SampleRef>,
    pub(super)     next: usize,
    pub(super)     emitted: bool,
}

/// The sans-IO MP4 reader. See the [module docs](self).
///
/// # What is structural, and what degrades
///
/// A box is **structural** when the samples cannot be located without it. Such
/// a box is read strictly: a declared count or size that runs past the box, a
/// FullBox version the crate does not model, or a header a size cannot hold is
/// a typed error. Bytes a structural box carries past its last declared field
/// are not an error: they are kept verbatim and written back, and reported in
/// [`Mode::Permissive`] as [`Warning::TrailingBytes`].
///
/// | Where | Structural (strict) | Degrades to raw carriage |
/// |---|---|---|
/// | top level | `ftyp`, `moov`, `moof`, `mdat`, `sidx`, `ssix`, `mfra` | any other box |
/// | `moov` | `mvhd`, `trak`, `mvex` | `udta`, `meta` and their typed atoms |
/// | `trak` | `tkhd`, `mdia` | `edts`/`elst`, `trgr`, `udta`/`meta` atoms |
/// | `mdia` | `mdhd`, `hdlr`, `minf` | `elng` |
/// | `minf` | `dinf`/`dref`, `stbl` | `vmhd`, `smhd`, `nmhd`, `hmhd`, `vvhd`, `gmhd` |
/// | `stbl` | `stsd`, `stts`, `ctts`, `stsc`, `stsz`/`stz2`, `stco`/`co64`, `stss`, `sdtp`, `stdp`, `padb` | a known four-CC whose parse fails (kept as `StblChild::Opaque`) |
/// | `moof` | `mfhd`, `tfhd`, `tfdt`, `trun` | a `traf` child the crate does not type |
/// | sample entry | the fixed entry fields and the codec config box | every other child, typed on demand |
///
/// A degraded box keeps its bytes, its four-CC and its position, so a rewrite
/// stays byte-exact; in [`Mode::Permissive`] it is reported as
/// [`Warning::UnrepresentableBox`] naming the box, its offset and the kind of
/// fault. A sample entry whose known four-CC fails additionally keeps the
/// parser's message in [`SampleEntryInfo::error`](crate::reader::SampleEntryInfo)
/// and is reported as [`Warning::UnparseableSampleEntry`].
///
/// # What is an error
///
/// Best effort is the default ([`Mode::Permissive`]): a fault that still
/// leaves media addressable is carried and published as a
/// [`Damage`](broadcast_core::damage::Damage) through [`Step::Damage`], and the
/// caller's
/// [`DamagePolicy`](broadcast_core::damage::DamagePolicy) decides whether that
/// report also stops the read. What is left as an [`Error`] is what no reader
/// can play past:
///
/// - no `moov` and no `moof` in a file that carries media: there is no track
///   table at all;
/// - a `moov` that states no track (a `trak` that cannot be read, such as one
///   whose `mdhd` timescale is 0 so none of its sample times mean anything, is
///   dropped and reported as [`DamageKind::TrackDropped`](broadcast_core::damage::DamageKind::TrackDropped)
///   instead, even when it was the only one);
/// - a still image, or a file of type declarations alone, is not this reader's:
///   it finishes with [`Step::Done`];
/// - a caller's [`Limits`] cap, which binds in both modes;
/// - a fault of the caller's own making: [`Error::SupplyMismatch`], a backward
///   seek over a [`Source::ForwardOnly`] input, or `supply` before a `step`;
/// - [`Error::Damage`], raised only because the caller's policy asked to stop.
///
/// Everything else — a sample table whose counts disagree, an extent outside
/// the file, a cut fragment, a track whose description cannot be read, a
/// damaged `stss`/`ctts`/`sdtp`/edit list, a missing or zero header duration, a
/// zero track timescale on a track with samples — costs only what it breaks
/// and is reported. [`Mode::Strict`] is the opt-in that refuses each of them
/// instead, for a validator.
#[derive(Debug)]
pub struct Reader {
    pub(super)     config: ReaderConfig,
    pub(super)     pending: Option<Pending>,
    pub(super)     pos: u64,
    pub(super)     highest_requested: u64,
    pub(super)     saw_mdat: bool,
    pub(super)     saw_moof: bool,
    pub(super)     saw_file_meta: bool,
    pub(super)     movie: Option<MovieBox>,
    pub(super)     brand: Option<FileTypeBox>,
    pub(super)     extended_type: Option<crate::segments::ExtendedTypeBox>,
    pub(super)     original_type: Option<crate::segments::OriginalFileTypeBox>,
    pub(super)     bootstrap_info: Option<crate::adobe::BootstrapInfoBox>,
    pub(super)     fragment_random_access: Option<crate::adobe::FragmentRandomAccessBox>,
    pub(super)     pending_prelude: Vec<FragmentPrelude>,
    pub(super)     identified_media: Vec<IdentifiedMediaData>,
    pub(super)     sample_references: Vec<Vec<DataReferenceBase>>,
    pub(super)     warnings: Vec<Warning>,
    pub(super)     reports: VecDeque<broadcast_core::damage::Damage>,
    pub(super)     deferred_warning: Option<Warning>,
    pub(super)     scan: Option<Scan>,
    pub(super)     mdat_truncation_reported: bool,
    pub(super)     fragment_truncation_reported: bool,
    pub(super)     tracks: Vec<TrackInfo>,
    pub(super)     cursors: Vec<CursorSlot>,
    pub(super)     emitted_tracks: bool,
    pub(super)     metadata: Option<MovieMetadata>,
    pub(super)     emitted_metadata: bool,
    pub(super)     done: bool,
    pub(super)     fragmented: bool,
    pub(super)     trex: Vec<TrackExtendsBox>,
    pub(super)     crypto: Vec<Option<TrackCrypto>>,
    pub(super)     progressive_iv_sizes: Vec<Option<u8>>,
    pub(super)     decode_times: Vec<u64>,
    /// Per track: whether a fragment has played since the walk was last
    /// repositioned, so its running decode time means something.
    pub(super)     played: Vec<bool>,
    pub(super)     sample_counts: Vec<u32>,
    pub(super)     fragments: VecDeque<FragmentState>,
    pub(super)     top_level: Vec<TopLevelBox>,
    pub(super)     carried_bytes: u64,
    pub(super)     ready: Option<ReadyFragment>,
    pub(super)     ready_queue: alloc::collections::VecDeque<ReadyFragment>,
    pub(super)     last_fragment: Option<(u64, Vec<SampleRef>)>,
    pub(super)     open_box: Option<ByteRange>,
    pub(super)     indexes: Vec<SegmentIndex>,
    pub(super)     index: crate::frag_layout::FragmentIndex,
    pub(super)     sidx_count: usize,
    pub(super)     first_sidx: Option<OpaqueBox>,
    pub(super)     first_ssix: Option<OpaqueBox>,
    pub(super)     last_ssix_offset: Option<u64>,
    pub(super)     seen_sidx_times: Vec<u64>,
    pub(super)     seen_sidx_offsets: Vec<u64>,
    pub(super)     between: Vec<crate::box_support::OpaqueBox>,
    pub(super)     pre_moov_between: usize,
    pub(super)     between_at_mdat: usize,
    pub(super)     media_lead: Option<ByteRange>,
    pub(super)     leading_mdats: Option<ByteRange>,
    pub(super)     first_chunk: Option<u64>,
    pub(super)     mdat_header: crate::plan::MdatHeaderForm,
    pub(super)     mdats: Vec<crate::plan::MdatSpan>,
    pub(super)     mdat_layout_warned: bool,
    pub(super)     track_fragments: Vec<u64>,
    pub(super)     last_mdat: Option<MdatRange>,
    pub(super)     earlier_mdats: alloc::collections::VecDeque<MdatRange>,
    pub(super)     behind_claimed: u64,
    pub(super)     subsegment_index: Option<crate::index_boxes::SubsegmentIndexBox>,
    pub(super)     level_assignment: Option<crate::index_boxes::LevelAssignmentBox>,
    pub(super)     seek: Option<SeekRequest>,
    #[cfg(feature = "scan-counters")]
    pub(super)     bytes_requested: u64,
    #[cfg(feature = "scan-counters")]
    pub(super)     fragment_resolutions: usize,
}
