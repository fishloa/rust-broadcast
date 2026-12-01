//! Hostile-input caps for the Phase 2 reader (streaming-first design §4.5).
//!
//! A crate that allocates whatever a downloaded file claims is not safe to hand
//! a download. Every count or size this crate reads from input is checked
//! against one of these caps before anything is allocated from it, so a hostile
//! header can only ever produce a typed [`Error::LimitExceeded`](crate::Error),
//! never an allocation it dictates.
//!
//! Two kinds of field live here and must not be confused:
//!
//! - **Hostile-input caps** bound what a count or size read from the file may
//!   make the crate allocate: walk depth, `moov` size, samples per track, one
//!   sample's size, one fragment's size, one metadata item's size.
//! - **Caller policy** is never chosen by this crate. The progressive writer's
//!   reorder buffer for an append-only sink has no default here; that
//!   constructor takes the cap as an argument.
//!
//! Every cap is a public field with no default: building a [`Limits`] names
//! each number, so the application that knows its input chooses them all.

/// Hostile-input caps for the reader and writer.
///
/// Every field is a number the caller chooses: the crate supplies none, so
/// there is no `Default` and no field means "unlimited". A value that is
/// large enough to be unreachable is the caller's decision, made where the
/// input's source is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum box-tree walk depth.
    pub max_depth: u32,
    /// Maximum `moov` box size, in bytes.
    pub max_moov_bytes: u64,
    /// Maximum samples in one track's sample table.
    pub max_samples_per_track: u32,
    /// Maximum size of one sample, in bytes.
    pub max_sample_bytes: u32,
    /// Maximum size of one fragment (`moof` + `mdat`), in bytes.
    pub max_fragment_bytes: u64,
    /// Maximum size of one metadata item, in bytes.
    pub max_metadata_item_bytes: u64,
    /// Maximum number of items in one `MetaBox`.
    pub max_items: u32,
    /// Maximum number of item properties in one `ipco`.
    pub max_properties: u32,
    /// Maximum number of item references.
    pub max_references: u32,
    /// Maximum number of `trun` samples the reader holds decoded across the
    /// `moof`s waiting for their `mdat`.
    ///
    /// A `moof` is charged by the samples it decodes to, not by its size in
    /// the file: a `trun` with no per-sample field costs nothing on the wire
    /// per sample. The count is checked before a `trun`'s samples are
    /// allocated.
    pub max_fragment_samples: u64,
    /// Maximum number of byte ranges one item's data may resolve to through
    /// its `iloc` extents and the items it is constructed from. The summed
    /// length of those ranges is bounded by
    /// [`Limits::max_metadata_item_bytes`].
    pub max_item_ranges: u64,
    /// Aggregate allowance of `trun` samples, per `moof` and per run of
    /// `moof`s waiting for their `mdat`, for entries that carry no per-sample
    /// field (every such entry is zero bytes wide, so the buffer length cannot
    /// bound the count).
    pub max_zero_width_trun_samples: usize,
    /// Indexes (`sidx`) the reader remembers from the walk.
    pub max_remembered_indexes: usize,
    /// Bytes of top-level boxes (`free`, `skip`, `uuid`, unknown boxes, a
    /// file-level `meta`) the reader keeps so a rewrite reproduces them. `0`
    /// keeps none: a demux reads only their headers. A box past the budget is
    /// not kept and is reported as a warning (an error under strict mode).
    pub max_carried_box_bytes: u64,
    /// Bytes the reader may scan for the next top-level box header after one
    /// declares an impossible size.
    pub max_resync_scan_bytes: u64,
    /// Maximum `mdat`/`imda` byte ranges the reader keeps for one queued
    /// fragment.
    pub max_mdat_ranges_per_fragment: u32,
    /// Maximum top-level boxes the item reader records for a byte-exact
    /// re-emit.
    pub max_top_level_boxes: u64,
}

impl Limits {
    /// The largest structure range the reader can demand: the larger of a
    /// whole `moov`/index box and a whole fragment.
    #[must_use]
    pub const fn max_need_bytes(&self) -> u64 {
        if self.max_moov_bytes > self.max_fragment_bytes {
            self.max_moov_bytes
        } else {
            self.max_fragment_bytes
        }
    }

    /// The caps for an in-memory slice parse. `Parse::parse(&[u8])` has no
    /// place for a caller's [`Limits`], and the caller already holds the slice,
    /// so every byte and entry count is derived from the slice's own length: a
    /// hostile count can never make the parse allocate more than the memory the
    /// caller handed over. Only two numbers are not derivable from the slice
    /// and stay constants: the recursion depth ([`SLICE_PARSE_DEPTH`], shaped by
    /// the box nesting the format defines) and the zero-width `trun` allowance
    /// ([`SLICE_PARSE_TRUN_SAMPLES_WITHOUT_FIELDS`]). A reader or driver never
    /// calls this: it takes the caller's [`Limits`].
    #[must_use]
    pub(crate) fn for_slice(input_len: usize) -> Self {
        let bytes = u64::try_from(input_len).unwrap_or(u64::MAX);
        let count = u32::try_from(input_len).unwrap_or(u32::MAX);
        Self {
            max_depth: SLICE_PARSE_DEPTH,
            max_moov_bytes: bytes,
            max_samples_per_track: count,
            max_sample_bytes: count,
            max_fragment_bytes: bytes,
            max_metadata_item_bytes: bytes,
            max_items: count,
            max_properties: count,
            max_references: count,
            max_fragment_samples: bytes,
            max_item_ranges: bytes,
            max_zero_width_trun_samples: SLICE_PARSE_TRUN_SAMPLES_WITHOUT_FIELDS,
            max_remembered_indexes: input_len,
            max_carried_box_bytes: bytes,
            max_resync_scan_bytes: bytes,
            max_mdat_ranges_per_fragment: count,
            max_top_level_boxes: bytes,
        }
    }
}

/// Bytes in one kibibyte.
const KIB: usize = 1024;

/// Recursion bound of the `Parse` entry points, which carry no [`Limits`]:
/// it protects the stack, not memory, and is shaped by the deepest box nesting
/// ISO/IEC 14496-12:2026 defines (`moov`/`trak`/`mdia`/`minf`/`stbl`/`stsd`/sample
/// entry/its child boxes), not a policy choice.
pub(crate) const SLICE_PARSE_DEPTH: u32 = 16;

/// Zero-width `trun` allowance of the `Parse` entry points, which carry no
/// [`Limits`]. Every such sample is zero bytes wide, so the slice length
/// cannot bound the count; a reader takes the caller's
/// [`Limits::max_zero_width_trun_samples`] instead.
pub(crate) const SLICE_PARSE_TRUN_SAMPLES_WITHOUT_FIELDS: usize = KIB * KIB;
