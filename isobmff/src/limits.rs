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
    /// Maximum number of items in one `MetaBox`: the `iinf` entries, the
    /// `iloc` entries, every item first named by an `iref` or an `iloc`, the
    /// items the `ipma` tables name, and the groups and group members of the
    /// `grpl`.
    pub max_items: u32,
    /// Maximum number of item properties in one `ipco`, and of property
    /// associations across the `ipma` tables.
    pub max_properties: u32,
    /// Maximum number of item references: the reference boxes of an `iref` and
    /// every item they point at.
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
    /// its `iloc` extents and the items it is constructed from, and the most
    /// ranges every item of the file may hold together (an item built from
    /// another repeats that item's ranges, so the per-item bound alone lets a
    /// chain of them grow without limit). The summed length of one item's
    /// ranges is bounded by [`Limits::max_metadata_item_bytes`].
    pub max_item_ranges: u64,
    /// Aggregate allowance of `trun` samples, per `moof` and per run of
    /// `moof`s waiting for their `mdat`, for entries that carry no per-sample
    /// field (every such entry is zero bytes wide, so the buffer length cannot
    /// bound the count).
    pub max_zero_width_trun_samples: usize,
    /// Indexes (`sidx`) the reader remembers from the walk. A seek also uses
    /// the index it is reading when the remembered ones are full, so a file
    /// with an index in front of every fragment seeks past the first of them;
    /// `0` remembers none and seeks through no `sidx`.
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
}

#[cfg(test)]
pub(crate) const TEST_LIMITS: Limits = Limits {
    max_depth: 16,
    max_moov_bytes: 1 << 30,
    max_samples_per_track: 1 << 24,
    max_sample_bytes: 1 << 28,
    max_fragment_bytes: 1 << 30,
    max_metadata_item_bytes: 1 << 30,
    max_items: 1 << 24,
    max_properties: 1 << 24,
    max_references: 1 << 24,
    max_fragment_samples: 1 << 30,
    max_item_ranges: 1 << 30,
    max_zero_width_trun_samples: 1 << 20,
    max_remembered_indexes: 1 << 20,
    max_carried_box_bytes: 1 << 30,
    max_resync_scan_bytes: 1 << 30,
    max_mdat_ranges_per_fragment: 1 << 20,
    max_top_level_boxes: 1 << 20,
};
