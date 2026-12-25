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

/// Bytes in one mebibyte, for the preset byte caps.
const BYTES_PER_MIB: u64 = 1 << 20;

/// Hostile-input caps for the reader and writer.
///
/// Every field is a number the caller chooses: the crate supplies none, so
/// there is no `Default` and no field means "unlimited". A value that is
/// large enough to be unreachable is the caller's decision, made where the
/// input's source is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    /// Maximum `trak` boxes the reader types in one `moov`. A `trak` past the
    /// cap is not typed, kept or carried: the reader reports one
    /// [`DamageKind::LimitReached`](broadcast_core::damage::DamageKind) for the
    /// whole run, and a strict read or a direct
    /// [`MovieBox::parse_with`](crate::init_segment::MovieBox) is
    /// [`Error::LimitExceeded`](crate::Error). A rewrite of such a file does
    /// not contain the tracks past the cap.
    pub max_tracks: u32,
    /// Maximum `traf` boxes the reader types in one `moof`, handled like
    /// [`Limits::max_tracks`].
    pub max_track_fragments: u32,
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
    max_tracks: 1 << 16,
    max_track_fragments: 1 << 16,
};

/// Every profile walks 16 levels, deeper than any real box tree.
const PRESET_MAX_DEPTH: u32 = 16;
/// Every profile: the old Server and Headend moov ceiling, 256 MiB (#4809).
const PRESET_MAX_MOOV_BYTES: u64 = 256 * broadcast_core::units::MIB;
/// Embedded: one million samples, hours of one track. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_SAMPLES_PER_TRACK_EMBEDDED: u32 = 1_000_000;
/// Device: ten million samples, a day of 60 fps video.
const PRESET_MAX_SAMPLES_PER_TRACK_DEVICE: u32 = 10_000_000;
/// Server: fifty million samples, the origin's value.
const PRESET_MAX_SAMPLES_PER_TRACK_SERVER: u32 = 50_000_000;
/// Headend: fifty million samples, the packager's value.
const PRESET_MAX_SAMPLES_PER_TRACK_HEADEND: u32 = 50_000_000;
/// Every profile: the shared 4K unit ceiling for one sample (#4809).
const PRESET_MAX_SAMPLE_BYTES: u32 = broadcast_core::units::UNIT_BYTES_4K as u32;
/// Every profile: the shared 4K unit ceiling for one fragment (#4809).
const PRESET_MAX_FRAGMENT_BYTES: u64 = broadcast_core::units::UNIT_BYTES_4K as u64;
/// Every profile: the old maximum metadata item ceiling, 16 MiB, a non-media bound (#4809).
const PRESET_MAX_METADATA_ITEM_BYTES: u64 = 16 * BYTES_PER_MIB;
/// Embedded: 1024 items, a gridded still image; provisional until measured (#4834): only the still-image `ItemReader` reads it, which no Embedded harness path drives yet.
const PRESET_MAX_ITEMS_EMBEDDED: u32 = 1024;
/// Device: 65 536 items, a large HEIF burst or tiled image.
const PRESET_MAX_ITEMS_DEVICE: u32 = 65_536;
/// Server: 1 048 576 items, far past any real file.
const PRESET_MAX_ITEMS_SERVER: u32 = 1 << 20;
/// Headend: 16 777 216 items, finite in place of the packager's former unlimited count.
const PRESET_MAX_ITEMS_HEADEND: u32 = 1 << 24;
/// Embedded: 1024 item properties; provisional until measured (#4834): only the still-image `ItemReader` reads it, which no Embedded harness path drives yet.
const PRESET_MAX_PROPERTIES_EMBEDDED: u32 = 1024;
/// Device: 65 536 item properties.
const PRESET_MAX_PROPERTIES_DEVICE: u32 = 65_536;
/// Server: 1 048 576 item properties.
const PRESET_MAX_PROPERTIES_SERVER: u32 = 1 << 20;
/// Headend: 16 777 216 item properties, finite in place of the former unlimited count.
const PRESET_MAX_PROPERTIES_HEADEND: u32 = 1 << 24;
/// Embedded: 1024 item references; provisional until measured (#4834): only the still-image `ItemReader` reads it, which no Embedded harness path drives yet.
const PRESET_MAX_REFERENCES_EMBEDDED: u32 = 1024;
/// Device: 65 536 item references.
const PRESET_MAX_REFERENCES_DEVICE: u32 = 65_536;
/// Server: 1 048 576 item references.
const PRESET_MAX_REFERENCES_SERVER: u32 = 1 << 20;
/// Headend: 16 777 216 item references, finite in place of the former unlimited count.
const PRESET_MAX_REFERENCES_HEADEND: u32 = 1 << 24;
/// Embedded: 65 536 decoded trun samples waiting for their mdat. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_FRAGMENT_SAMPLES_EMBEDDED: u64 = 1 << 16;
/// Device: 1 048 576 decoded trun samples.
const PRESET_MAX_FRAGMENT_SAMPLES_DEVICE: u64 = 1 << 20;
/// Server: 16 777 216 decoded trun samples.
const PRESET_MAX_FRAGMENT_SAMPLES_SERVER: u64 = 1 << 24;
/// Headend: 2^30 decoded trun samples, finite in place of the former unlimited count.
const PRESET_MAX_FRAGMENT_SAMPLES_HEADEND: u64 = 1 << 30;
/// Embedded: 4096 item data ranges; provisional until measured (#4834): only the still-image `ItemReader` reads it, which no Embedded harness path drives yet.
const PRESET_MAX_ITEM_RANGES_EMBEDDED: u64 = 1 << 12;
/// Device: 65 536 item data ranges.
const PRESET_MAX_ITEM_RANGES_DEVICE: u64 = 1 << 16;
/// Server: 1 048 576 item data ranges.
const PRESET_MAX_ITEM_RANGES_SERVER: u64 = 1 << 20;
/// Headend: 16 777 216 item data ranges, finite in place of the former unlimited count.
const PRESET_MAX_ITEM_RANGES_HEADEND: u64 = 1 << 24;
/// Embedded: 65 536 zero-width trun entries. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_FIELDLESS_TRUN_SAMPLES_EMBEDDED: usize = 1 << 16;
/// Device: 1 048 576 zero-width trun entries.
const PRESET_MAX_FIELDLESS_TRUN_SAMPLES_DEVICE: usize = 1 << 20;
/// Server: 1 048 576 zero-width trun entries, the origin's value.
const PRESET_MAX_FIELDLESS_TRUN_SAMPLES_SERVER: usize = 1 << 20;
/// Headend: 1 048 576 zero-width trun entries, the packager's value.
const PRESET_MAX_FIELDLESS_TRUN_SAMPLES_HEADEND: usize = 1 << 20;
/// Embedded: 4 remembered sidx indexes. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_REMEMBERED_INDEXES_EMBEDDED: usize = 4;
/// Device: 16 remembered sidx indexes.
const PRESET_MAX_REMEMBERED_INDEXES_DEVICE: usize = 16;
/// Server: 16 remembered sidx indexes, the origin's value.
const PRESET_MAX_REMEMBERED_INDEXES_SERVER: usize = 16;
/// Headend: 16 remembered sidx indexes, the packager's value.
const PRESET_MAX_REMEMBERED_INDEXES_HEADEND: usize = 16;
/// Embedded: carry no top-level box body for a rewrite. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_CARRIED_BOX_BYTES_EMBEDDED: u64 = 0;
/// Device: carry no top-level box body for a rewrite.
const PRESET_MAX_CARRIED_BOX_BYTES_DEVICE: u64 = 0;
/// Server: carry 1 MiB of top-level box bodies, the origin's byte-exact rewrite bound.
const PRESET_MAX_CARRIED_BOX_BYTES_SERVER: u64 = BYTES_PER_MIB;
/// Headend: carry 16 MiB of top-level box bodies, the packager's byte-exact rewrite bound.
const PRESET_MAX_CARRIED_BOX_BYTES_HEADEND: u64 = 16 * BYTES_PER_MIB;
/// Embedded: 1 MiB scanned for the next box after an impossible size. No run-time cost: a timing or retry count.
const PRESET_MAX_RESYNC_SCAN_BYTES_EMBEDDED: u64 = BYTES_PER_MIB;
/// Device: 64 MiB scanned for the next box.
const PRESET_MAX_RESYNC_SCAN_BYTES_DEVICE: u64 = 64 * BYTES_PER_MIB;
/// Server: 256 MiB scanned for the next box.
const PRESET_MAX_RESYNC_SCAN_BYTES_SERVER: u64 = 256 * BYTES_PER_MIB;
/// Headend: 1 GiB scanned, finite in place of the packager's former unlimited scan.
const PRESET_MAX_RESYNC_SCAN_BYTES_HEADEND: u64 = 1024 * BYTES_PER_MIB;
/// Embedded: 1024 mdat ranges per queued fragment. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_EMBEDDED: u32 = 1024;
/// Device: 65 536 mdat ranges per queued fragment.
const PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_DEVICE: u32 = 1 << 16;
/// Server: 65 536 mdat ranges, the origin's value.
const PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_SERVER: u32 = 1 << 16;
/// Headend: 65 536 mdat ranges, the packager's value.
const PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_HEADEND: u32 = 1 << 16;
/// Embedded: 4096 top-level boxes recorded for a re-emit; provisional until measured (#4834): only the still-image `ItemReader` reads it, which no Embedded harness path drives yet.
const PRESET_MAX_TOP_LEVEL_BOXES_EMBEDDED: u64 = 4096;
/// Device: 1 048 576 top-level boxes.
const PRESET_MAX_TOP_LEVEL_BOXES_DEVICE: u64 = 1 << 20;
/// Server: 1 048 576 top-level boxes, the origin's value.
const PRESET_MAX_TOP_LEVEL_BOXES_SERVER: u64 = 1 << 20;
/// Headend: 1 048 576 top-level boxes, the packager's value.
const PRESET_MAX_TOP_LEVEL_BOXES_HEADEND: u64 = 1 << 20;
/// Embedded: 256 tracks per movie, fifty times the five of the busiest fixture (a camera file with telemetry).
const PRESET_MAX_TRACKS_EMBEDDED: u32 = 256;
/// Device: 4096 tracks per movie.
const PRESET_MAX_TRACKS_DEVICE: u32 = 4096;
/// Server: 16 384 tracks per movie, three thousand times any fixture; an empty `trak` is 8 bytes, so the cap bounds the heap a hostile `moov` costs to a few megabytes.
const PRESET_MAX_TRACKS_SERVER: u32 = 1 << 14;
/// Headend: 65 536 tracks per movie, a packager muxing a very large multiplex.
const PRESET_MAX_TRACKS_HEADEND: u32 = 1 << 16;
/// Embedded: 256 track fragments per fragment, the track cap.
const PRESET_MAX_TRACK_FRAGMENTS_EMBEDDED: u32 = 256;
/// Device: 4096 track fragments per fragment, the track cap.
const PRESET_MAX_TRACK_FRAGMENTS_DEVICE: u32 = 4096;
/// Server: 16 384 track fragments per fragment, the track cap.
const PRESET_MAX_TRACK_FRAGMENTS_SERVER: u32 = 1 << 14;
/// Headend: 65 536 track fragments per fragment, the track cap.
const PRESET_MAX_TRACK_FRAGMENTS_HEADEND: u32 = 1 << 16;

impl Limits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_depth: PRESET_MAX_DEPTH,
            max_moov_bytes: PRESET_MAX_MOOV_BYTES,
            max_samples_per_track: profile.select(
                PRESET_MAX_SAMPLES_PER_TRACK_EMBEDDED,
                PRESET_MAX_SAMPLES_PER_TRACK_DEVICE,
                PRESET_MAX_SAMPLES_PER_TRACK_SERVER,
                PRESET_MAX_SAMPLES_PER_TRACK_HEADEND,
            ),
            max_sample_bytes: PRESET_MAX_SAMPLE_BYTES,
            max_fragment_bytes: PRESET_MAX_FRAGMENT_BYTES,
            max_metadata_item_bytes: PRESET_MAX_METADATA_ITEM_BYTES,
            max_items: profile.select(
                PRESET_MAX_ITEMS_EMBEDDED,
                PRESET_MAX_ITEMS_DEVICE,
                PRESET_MAX_ITEMS_SERVER,
                PRESET_MAX_ITEMS_HEADEND,
            ),
            max_properties: profile.select(
                PRESET_MAX_PROPERTIES_EMBEDDED,
                PRESET_MAX_PROPERTIES_DEVICE,
                PRESET_MAX_PROPERTIES_SERVER,
                PRESET_MAX_PROPERTIES_HEADEND,
            ),
            max_references: profile.select(
                PRESET_MAX_REFERENCES_EMBEDDED,
                PRESET_MAX_REFERENCES_DEVICE,
                PRESET_MAX_REFERENCES_SERVER,
                PRESET_MAX_REFERENCES_HEADEND,
            ),
            max_fragment_samples: profile.select(
                PRESET_MAX_FRAGMENT_SAMPLES_EMBEDDED,
                PRESET_MAX_FRAGMENT_SAMPLES_DEVICE,
                PRESET_MAX_FRAGMENT_SAMPLES_SERVER,
                PRESET_MAX_FRAGMENT_SAMPLES_HEADEND,
            ),
            max_item_ranges: profile.select(
                PRESET_MAX_ITEM_RANGES_EMBEDDED,
                PRESET_MAX_ITEM_RANGES_DEVICE,
                PRESET_MAX_ITEM_RANGES_SERVER,
                PRESET_MAX_ITEM_RANGES_HEADEND,
            ),
            max_zero_width_trun_samples: profile.select(
                PRESET_MAX_FIELDLESS_TRUN_SAMPLES_EMBEDDED,
                PRESET_MAX_FIELDLESS_TRUN_SAMPLES_DEVICE,
                PRESET_MAX_FIELDLESS_TRUN_SAMPLES_SERVER,
                PRESET_MAX_FIELDLESS_TRUN_SAMPLES_HEADEND,
            ),
            max_remembered_indexes: profile.select(
                PRESET_MAX_REMEMBERED_INDEXES_EMBEDDED,
                PRESET_MAX_REMEMBERED_INDEXES_DEVICE,
                PRESET_MAX_REMEMBERED_INDEXES_SERVER,
                PRESET_MAX_REMEMBERED_INDEXES_HEADEND,
            ),
            max_carried_box_bytes: profile.select(
                PRESET_MAX_CARRIED_BOX_BYTES_EMBEDDED,
                PRESET_MAX_CARRIED_BOX_BYTES_DEVICE,
                PRESET_MAX_CARRIED_BOX_BYTES_SERVER,
                PRESET_MAX_CARRIED_BOX_BYTES_HEADEND,
            ),
            max_resync_scan_bytes: profile.select(
                PRESET_MAX_RESYNC_SCAN_BYTES_EMBEDDED,
                PRESET_MAX_RESYNC_SCAN_BYTES_DEVICE,
                PRESET_MAX_RESYNC_SCAN_BYTES_SERVER,
                PRESET_MAX_RESYNC_SCAN_BYTES_HEADEND,
            ),
            max_mdat_ranges_per_fragment: profile.select(
                PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_EMBEDDED,
                PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_DEVICE,
                PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_SERVER,
                PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_HEADEND,
            ),
            max_top_level_boxes: profile.select(
                PRESET_MAX_TOP_LEVEL_BOXES_EMBEDDED,
                PRESET_MAX_TOP_LEVEL_BOXES_DEVICE,
                PRESET_MAX_TOP_LEVEL_BOXES_SERVER,
                PRESET_MAX_TOP_LEVEL_BOXES_HEADEND,
            ),
            max_tracks: profile.select(
                PRESET_MAX_TRACKS_EMBEDDED,
                PRESET_MAX_TRACKS_DEVICE,
                PRESET_MAX_TRACKS_SERVER,
                PRESET_MAX_TRACKS_HEADEND,
            ),
            max_track_fragments: profile.select(
                PRESET_MAX_TRACK_FRAGMENTS_EMBEDDED,
                PRESET_MAX_TRACK_FRAGMENTS_DEVICE,
                PRESET_MAX_TRACK_FRAGMENTS_SERVER,
                PRESET_MAX_TRACK_FRAGMENTS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Replace [`Self::max_moov_bytes`].
    #[must_use]
    pub const fn with_max_moov_bytes(mut self, max_moov_bytes: u64) -> Self {
        self.max_moov_bytes = max_moov_bytes;
        self
    }

    /// Replace [`Self::max_samples_per_track`].
    #[must_use]
    pub const fn with_max_samples_per_track(mut self, max_samples_per_track: u32) -> Self {
        self.max_samples_per_track = max_samples_per_track;
        self
    }

    /// Replace [`Self::max_sample_bytes`].
    #[must_use]
    pub const fn with_max_sample_bytes(mut self, max_sample_bytes: u32) -> Self {
        self.max_sample_bytes = max_sample_bytes;
        self
    }

    /// Replace [`Self::max_fragment_bytes`].
    #[must_use]
    pub const fn with_max_fragment_bytes(mut self, max_fragment_bytes: u64) -> Self {
        self.max_fragment_bytes = max_fragment_bytes;
        self
    }

    /// Replace [`Self::max_metadata_item_bytes`].
    #[must_use]
    pub const fn with_max_metadata_item_bytes(mut self, max_metadata_item_bytes: u64) -> Self {
        self.max_metadata_item_bytes = max_metadata_item_bytes;
        self
    }

    /// Replace [`Self::max_items`].
    #[must_use]
    pub const fn with_max_items(mut self, max_items: u32) -> Self {
        self.max_items = max_items;
        self
    }

    /// Replace [`Self::max_properties`].
    #[must_use]
    pub const fn with_max_properties(mut self, max_properties: u32) -> Self {
        self.max_properties = max_properties;
        self
    }

    /// Replace [`Self::max_references`].
    #[must_use]
    pub const fn with_max_references(mut self, max_references: u32) -> Self {
        self.max_references = max_references;
        self
    }

    /// Replace [`Self::max_fragment_samples`].
    #[must_use]
    pub const fn with_max_fragment_samples(mut self, max_fragment_samples: u64) -> Self {
        self.max_fragment_samples = max_fragment_samples;
        self
    }

    /// Replace [`Self::max_item_ranges`].
    #[must_use]
    pub const fn with_max_item_ranges(mut self, max_item_ranges: u64) -> Self {
        self.max_item_ranges = max_item_ranges;
        self
    }

    /// Replace [`Self::max_zero_width_trun_samples`].
    #[must_use]
    pub const fn with_max_zero_width_trun_samples(
        mut self,
        max_zero_width_trun_samples: usize,
    ) -> Self {
        self.max_zero_width_trun_samples = max_zero_width_trun_samples;
        self
    }

    /// Replace [`Self::max_remembered_indexes`].
    #[must_use]
    pub const fn with_max_remembered_indexes(mut self, max_remembered_indexes: usize) -> Self {
        self.max_remembered_indexes = max_remembered_indexes;
        self
    }

    /// Replace [`Self::max_carried_box_bytes`].
    #[must_use]
    pub const fn with_max_carried_box_bytes(mut self, max_carried_box_bytes: u64) -> Self {
        self.max_carried_box_bytes = max_carried_box_bytes;
        self
    }

    /// Replace [`Self::max_resync_scan_bytes`].
    #[must_use]
    pub const fn with_max_resync_scan_bytes(mut self, max_resync_scan_bytes: u64) -> Self {
        self.max_resync_scan_bytes = max_resync_scan_bytes;
        self
    }

    /// Replace [`Self::max_mdat_ranges_per_fragment`].
    #[must_use]
    pub const fn with_max_mdat_ranges_per_fragment(
        mut self,
        max_mdat_ranges_per_fragment: u32,
    ) -> Self {
        self.max_mdat_ranges_per_fragment = max_mdat_ranges_per_fragment;
        self
    }

    /// Replace [`Self::max_top_level_boxes`].
    #[must_use]
    pub const fn with_max_top_level_boxes(mut self, max_top_level_boxes: u64) -> Self {
        self.max_top_level_boxes = max_top_level_boxes;
        self
    }

    /// Replace [`Self::max_tracks`].
    #[must_use]
    pub const fn with_max_tracks(mut self, max_tracks: u32) -> Self {
        self.max_tracks = max_tracks;
        self
    }

    /// Replace [`Self::max_track_fragments`].
    #[must_use]
    pub const fn with_max_track_fragments(mut self, max_track_fragments: u32) -> Self {
        self.max_track_fragments = max_track_fragments;
        self
    }
}

#[cfg(test)]
mod limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = Limits::for_profile(Profile::Embedded);
            assert_eq!(limits.max_depth, PRESET_MAX_DEPTH, "max_depth");
            assert_eq!(
                limits.max_moov_bytes, PRESET_MAX_MOOV_BYTES,
                "max_moov_bytes"
            );
            assert_eq!(
                limits.max_samples_per_track, PRESET_MAX_SAMPLES_PER_TRACK_EMBEDDED,
                "max_samples_per_track"
            );
            assert_eq!(
                limits.max_sample_bytes, PRESET_MAX_SAMPLE_BYTES,
                "max_sample_bytes"
            );
            assert_eq!(
                limits.max_fragment_bytes, PRESET_MAX_FRAGMENT_BYTES,
                "max_fragment_bytes"
            );
            assert_eq!(
                limits.max_metadata_item_bytes, PRESET_MAX_METADATA_ITEM_BYTES,
                "max_metadata_item_bytes"
            );
            assert_eq!(limits.max_items, PRESET_MAX_ITEMS_EMBEDDED, "max_items");
            assert_eq!(
                limits.max_properties, PRESET_MAX_PROPERTIES_EMBEDDED,
                "max_properties"
            );
            assert_eq!(
                limits.max_references, PRESET_MAX_REFERENCES_EMBEDDED,
                "max_references"
            );
            assert_eq!(
                limits.max_fragment_samples, PRESET_MAX_FRAGMENT_SAMPLES_EMBEDDED,
                "max_fragment_samples"
            );
            assert_eq!(
                limits.max_item_ranges, PRESET_MAX_ITEM_RANGES_EMBEDDED,
                "max_item_ranges"
            );
            assert_eq!(
                limits.max_zero_width_trun_samples, PRESET_MAX_FIELDLESS_TRUN_SAMPLES_EMBEDDED,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                limits.max_remembered_indexes, PRESET_MAX_REMEMBERED_INDEXES_EMBEDDED,
                "max_remembered_indexes"
            );
            assert_eq!(
                limits.max_carried_box_bytes, PRESET_MAX_CARRIED_BOX_BYTES_EMBEDDED,
                "max_carried_box_bytes"
            );
            assert_eq!(
                limits.max_resync_scan_bytes, PRESET_MAX_RESYNC_SCAN_BYTES_EMBEDDED,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                limits.max_mdat_ranges_per_fragment, PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_EMBEDDED,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                limits.max_top_level_boxes, PRESET_MAX_TOP_LEVEL_BOXES_EMBEDDED,
                "max_top_level_boxes"
            );
            assert_eq!(limits.max_tracks, PRESET_MAX_TRACKS_EMBEDDED, "max_tracks");
            assert_eq!(
                limits.max_track_fragments, PRESET_MAX_TRACK_FRAGMENTS_EMBEDDED,
                "max_track_fragments"
            );
        }
        {
            let limits = Limits::for_profile(Profile::Device);
            assert_eq!(limits.max_depth, PRESET_MAX_DEPTH, "max_depth");
            assert_eq!(
                limits.max_moov_bytes, PRESET_MAX_MOOV_BYTES,
                "max_moov_bytes"
            );
            assert_eq!(
                limits.max_samples_per_track, PRESET_MAX_SAMPLES_PER_TRACK_DEVICE,
                "max_samples_per_track"
            );
            assert_eq!(
                limits.max_sample_bytes, PRESET_MAX_SAMPLE_BYTES,
                "max_sample_bytes"
            );
            assert_eq!(
                limits.max_fragment_bytes, PRESET_MAX_FRAGMENT_BYTES,
                "max_fragment_bytes"
            );
            assert_eq!(
                limits.max_metadata_item_bytes, PRESET_MAX_METADATA_ITEM_BYTES,
                "max_metadata_item_bytes"
            );
            assert_eq!(limits.max_items, PRESET_MAX_ITEMS_DEVICE, "max_items");
            assert_eq!(
                limits.max_properties, PRESET_MAX_PROPERTIES_DEVICE,
                "max_properties"
            );
            assert_eq!(
                limits.max_references, PRESET_MAX_REFERENCES_DEVICE,
                "max_references"
            );
            assert_eq!(
                limits.max_fragment_samples, PRESET_MAX_FRAGMENT_SAMPLES_DEVICE,
                "max_fragment_samples"
            );
            assert_eq!(
                limits.max_item_ranges, PRESET_MAX_ITEM_RANGES_DEVICE,
                "max_item_ranges"
            );
            assert_eq!(
                limits.max_zero_width_trun_samples, PRESET_MAX_FIELDLESS_TRUN_SAMPLES_DEVICE,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                limits.max_remembered_indexes, PRESET_MAX_REMEMBERED_INDEXES_DEVICE,
                "max_remembered_indexes"
            );
            assert_eq!(
                limits.max_carried_box_bytes, PRESET_MAX_CARRIED_BOX_BYTES_DEVICE,
                "max_carried_box_bytes"
            );
            assert_eq!(
                limits.max_resync_scan_bytes, PRESET_MAX_RESYNC_SCAN_BYTES_DEVICE,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                limits.max_mdat_ranges_per_fragment, PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_DEVICE,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                limits.max_top_level_boxes, PRESET_MAX_TOP_LEVEL_BOXES_DEVICE,
                "max_top_level_boxes"
            );
            assert_eq!(limits.max_tracks, PRESET_MAX_TRACKS_DEVICE, "max_tracks");
            assert_eq!(
                limits.max_track_fragments, PRESET_MAX_TRACK_FRAGMENTS_DEVICE,
                "max_track_fragments"
            );
        }
        {
            let limits = Limits::for_profile(Profile::Server);
            assert_eq!(limits.max_depth, PRESET_MAX_DEPTH, "max_depth");
            assert_eq!(
                limits.max_moov_bytes, PRESET_MAX_MOOV_BYTES,
                "max_moov_bytes"
            );
            assert_eq!(
                limits.max_samples_per_track, PRESET_MAX_SAMPLES_PER_TRACK_SERVER,
                "max_samples_per_track"
            );
            assert_eq!(
                limits.max_sample_bytes, PRESET_MAX_SAMPLE_BYTES,
                "max_sample_bytes"
            );
            assert_eq!(
                limits.max_fragment_bytes, PRESET_MAX_FRAGMENT_BYTES,
                "max_fragment_bytes"
            );
            assert_eq!(
                limits.max_metadata_item_bytes, PRESET_MAX_METADATA_ITEM_BYTES,
                "max_metadata_item_bytes"
            );
            assert_eq!(limits.max_items, PRESET_MAX_ITEMS_SERVER, "max_items");
            assert_eq!(
                limits.max_properties, PRESET_MAX_PROPERTIES_SERVER,
                "max_properties"
            );
            assert_eq!(
                limits.max_references, PRESET_MAX_REFERENCES_SERVER,
                "max_references"
            );
            assert_eq!(
                limits.max_fragment_samples, PRESET_MAX_FRAGMENT_SAMPLES_SERVER,
                "max_fragment_samples"
            );
            assert_eq!(
                limits.max_item_ranges, PRESET_MAX_ITEM_RANGES_SERVER,
                "max_item_ranges"
            );
            assert_eq!(
                limits.max_zero_width_trun_samples, PRESET_MAX_FIELDLESS_TRUN_SAMPLES_SERVER,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                limits.max_remembered_indexes, PRESET_MAX_REMEMBERED_INDEXES_SERVER,
                "max_remembered_indexes"
            );
            assert_eq!(
                limits.max_carried_box_bytes, PRESET_MAX_CARRIED_BOX_BYTES_SERVER,
                "max_carried_box_bytes"
            );
            assert_eq!(
                limits.max_resync_scan_bytes, PRESET_MAX_RESYNC_SCAN_BYTES_SERVER,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                limits.max_mdat_ranges_per_fragment, PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_SERVER,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                limits.max_top_level_boxes, PRESET_MAX_TOP_LEVEL_BOXES_SERVER,
                "max_top_level_boxes"
            );
            assert_eq!(limits.max_tracks, PRESET_MAX_TRACKS_SERVER, "max_tracks");
            assert_eq!(
                limits.max_track_fragments, PRESET_MAX_TRACK_FRAGMENTS_SERVER,
                "max_track_fragments"
            );
        }
        {
            let limits = Limits::for_profile(Profile::Headend);
            assert_eq!(limits.max_depth, PRESET_MAX_DEPTH, "max_depth");
            assert_eq!(
                limits.max_moov_bytes, PRESET_MAX_MOOV_BYTES,
                "max_moov_bytes"
            );
            assert_eq!(
                limits.max_samples_per_track, PRESET_MAX_SAMPLES_PER_TRACK_HEADEND,
                "max_samples_per_track"
            );
            assert_eq!(
                limits.max_sample_bytes, PRESET_MAX_SAMPLE_BYTES,
                "max_sample_bytes"
            );
            assert_eq!(
                limits.max_fragment_bytes, PRESET_MAX_FRAGMENT_BYTES,
                "max_fragment_bytes"
            );
            assert_eq!(
                limits.max_metadata_item_bytes, PRESET_MAX_METADATA_ITEM_BYTES,
                "max_metadata_item_bytes"
            );
            assert_eq!(limits.max_items, PRESET_MAX_ITEMS_HEADEND, "max_items");
            assert_eq!(
                limits.max_properties, PRESET_MAX_PROPERTIES_HEADEND,
                "max_properties"
            );
            assert_eq!(
                limits.max_references, PRESET_MAX_REFERENCES_HEADEND,
                "max_references"
            );
            assert_eq!(
                limits.max_fragment_samples, PRESET_MAX_FRAGMENT_SAMPLES_HEADEND,
                "max_fragment_samples"
            );
            assert_eq!(
                limits.max_item_ranges, PRESET_MAX_ITEM_RANGES_HEADEND,
                "max_item_ranges"
            );
            assert_eq!(
                limits.max_zero_width_trun_samples, PRESET_MAX_FIELDLESS_TRUN_SAMPLES_HEADEND,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                limits.max_remembered_indexes, PRESET_MAX_REMEMBERED_INDEXES_HEADEND,
                "max_remembered_indexes"
            );
            assert_eq!(
                limits.max_carried_box_bytes, PRESET_MAX_CARRIED_BOX_BYTES_HEADEND,
                "max_carried_box_bytes"
            );
            assert_eq!(
                limits.max_resync_scan_bytes, PRESET_MAX_RESYNC_SCAN_BYTES_HEADEND,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                limits.max_mdat_ranges_per_fragment, PRESET_MAX_MDAT_RANGES_PER_FRAGMENT_HEADEND,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                limits.max_top_level_boxes, PRESET_MAX_TOP_LEVEL_BOXES_HEADEND,
                "max_top_level_boxes"
            );
            assert_eq!(limits.max_tracks, PRESET_MAX_TRACKS_HEADEND, "max_tracks");
            assert_eq!(
                limits.max_track_fragments, PRESET_MAX_TRACK_FRAGMENTS_HEADEND,
                "max_track_fragments"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_moov_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_moov_bytes: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_samples_per_track);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_samples_per_track: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_sample_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_sample_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_fragment_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_fragment_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_metadata_item_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_metadata_item_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_items);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_items: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_properties);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_properties: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_references);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_references: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_fragment_samples);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_fragment_samples: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_item_ranges);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_item_ranges: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_zero_width_trun_samples);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_zero_width_trun_samples: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_remembered_indexes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_remembered_indexes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_carried_box_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_carried_box_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_resync_scan_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_resync_scan_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_mdat_ranges_per_fragment);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_mdat_ranges_per_fragment: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_top_level_boxes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_top_level_boxes: {v:?}"
        );
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_tracks);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_tracks: {v:?}");
        let v = Profile::ALL.map(|p| Limits::for_profile(p).max_track_fragments);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_track_fragments: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_depth(value);
            assert_eq!(changed.max_depth, value);
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_moov_bytes(value);
            assert_eq!(changed.max_moov_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_samples_per_track(value);
            assert_eq!(changed.max_samples_per_track, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_sample_bytes(value);
            assert_eq!(changed.max_sample_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_fragment_bytes(value);
            assert_eq!(changed.max_fragment_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_metadata_item_bytes(value);
            assert_eq!(changed.max_metadata_item_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_items(value);
            assert_eq!(changed.max_items, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_properties(value);
            assert_eq!(changed.max_properties, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_references(value);
            assert_eq!(changed.max_references, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_fragment_samples(value);
            assert_eq!(changed.max_fragment_samples, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_item_ranges(value);
            assert_eq!(changed.max_item_ranges, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_zero_width_trun_samples(value);
            assert_eq!(changed.max_zero_width_trun_samples, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_remembered_indexes(value);
            assert_eq!(changed.max_remembered_indexes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_carried_box_bytes(value);
            assert_eq!(changed.max_carried_box_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_resync_scan_bytes(value);
            assert_eq!(changed.max_resync_scan_bytes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_mdat_ranges_per_fragment(value);
            assert_eq!(changed.max_mdat_ranges_per_fragment, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_top_level_boxes, base.max_top_level_boxes,
                "max_top_level_boxes"
            );
        }
        {
            let base = Limits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_top_level_boxes(value);
            assert_eq!(changed.max_top_level_boxes, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(
                changed.max_moov_bytes, base.max_moov_bytes,
                "max_moov_bytes"
            );
            assert_eq!(
                changed.max_samples_per_track, base.max_samples_per_track,
                "max_samples_per_track"
            );
            assert_eq!(
                changed.max_sample_bytes, base.max_sample_bytes,
                "max_sample_bytes"
            );
            assert_eq!(
                changed.max_fragment_bytes, base.max_fragment_bytes,
                "max_fragment_bytes"
            );
            assert_eq!(
                changed.max_metadata_item_bytes, base.max_metadata_item_bytes,
                "max_metadata_item_bytes"
            );
            assert_eq!(changed.max_items, base.max_items, "max_items");
            assert_eq!(
                changed.max_properties, base.max_properties,
                "max_properties"
            );
            assert_eq!(
                changed.max_references, base.max_references,
                "max_references"
            );
            assert_eq!(
                changed.max_fragment_samples, base.max_fragment_samples,
                "max_fragment_samples"
            );
            assert_eq!(
                changed.max_item_ranges, base.max_item_ranges,
                "max_item_ranges"
            );
            assert_eq!(
                changed.max_zero_width_trun_samples, base.max_zero_width_trun_samples,
                "max_zero_width_trun_samples"
            );
            assert_eq!(
                changed.max_remembered_indexes, base.max_remembered_indexes,
                "max_remembered_indexes"
            );
            assert_eq!(
                changed.max_carried_box_bytes, base.max_carried_box_bytes,
                "max_carried_box_bytes"
            );
            assert_eq!(
                changed.max_resync_scan_bytes, base.max_resync_scan_bytes,
                "max_resync_scan_bytes"
            );
            assert_eq!(
                changed.max_mdat_ranges_per_fragment, base.max_mdat_ranges_per_fragment,
                "max_mdat_ranges_per_fragment"
            );
        }
    }

    #[test]
    fn track_setters_change_only_their_field() {
        let base = Limits::for_profile(Profile::Server);
        let tracks = base.with_max_tracks(3);
        assert_eq!(tracks.max_tracks, 3);
        assert_eq!(tracks.max_track_fragments, base.max_track_fragments);
        assert_eq!(tracks.max_items, base.max_items);
        let fragments = base.with_max_track_fragments(3);
        assert_eq!(fragments.max_track_fragments, 3);
        assert_eq!(fragments.max_tracks, base.max_tracks);
        assert_eq!(fragments.max_items, base.max_items);
    }
}
