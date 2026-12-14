//! Hostile-input caps for the element walker and typed parsers.
//!
//! A crate that allocates whatever a downloaded file claims is not safe to hand
//! a download. Every depth, count or size this crate reads from input is
//! checked against one of these caps before anything is allocated from it, so a
//! hostile header can only ever produce a typed
//! [`Error::LimitExceeded`](crate::Error), never an allocation it dictates.
//!
//! A caller starts from the [`Limits::for_profile`] preset of its deployment
//! class, whose every value is a documented constant below, and adjusts any cap
//! with a [`with_*`](Limits::with_max_depth) setter. A cap on one element
//! describes what real files need and is the same on every profile; a cap on
//! how many things are held at once is a memory budget and grows with the
//! profile, as in `isobmff::Limits`.

use broadcast_core::Profile;
use broadcast_core::units::{MIB, UNIT_BYTES_4K};

/// Every profile: 32 levels, the depth every caller used, room for nested
/// `ChapterAtom` and `SimpleTag` chains deeper than any ISO BMFF box tree.
const MKV_MAX_DEPTH: u32 = 32;
/// Every profile: the shared 4K unit ceiling for one Block (#4809), the same
/// bound as `isobmff::Limits::max_sample_bytes`.
const MKV_MAX_ELEMENT_BYTES: u64 = UNIT_BYTES_4K as u64;
/// File-pipeline preset: a whole program file may carry a frame larger than
/// the 4 KiB network unit, bounded here by the caller's file budget.
const MKV_MAX_FILE_ELEMENT_BYTES: u64 = 256 * MIB;
/// Every profile: 16 MiB for one buffered `SeekHead`, `Info`, `Tracks` or
/// `Cues`, the value every caller used.
const MKV_MAX_MASTER_BYTES: u64 = 16 * MIB;
/// Every profile: 256 tracks, the value every caller used; a track costs too
/// little to scale.
const MKV_MAX_TRACKS: u32 = 256;
/// Every profile: 256 frames, all a lace can describe (RFC 9559 §12: the
/// frame count is one byte holding the count minus one).
const MKV_MAX_LACE_FRAMES: u32 = 256;
/// Every profile: 64 KiB for one Block header prefetch, the value every caller
/// used.
const MKV_MAX_BLOCK_HEADER_BYTES: u64 = 64 * 1024;
/// Every profile: 1 MiB handed over by one read demand, the value every caller
/// used.
const MKV_MAX_READ_BYTES: u64 = MIB;
/// Embedded: 65 536 children of one master, the `isobmff` Embedded trun-sample
/// count (a Cluster is Matroska's fragment).
const MKV_MAX_CHILDREN_EMBEDDED: u32 = 1 << 16;
/// Device: 1 048 576 children of one master.
const MKV_MAX_CHILDREN_DEVICE: u32 = 1 << 20;
/// Server: 16 777 216 children of one master.
const MKV_MAX_CHILDREN_SERVER: u32 = 1 << 24;
/// Headend: 2^30 children of one master, finite in place of an unbounded count.
const MKV_MAX_CHILDREN_HEADEND: u32 = 1 << 30;
/// Embedded: 1024 `CuePoint`s held for seeking, the `isobmff` Embedded item
/// count; about 85 minutes of 5 s Clusters.
const MKV_MAX_CUES_EMBEDDED: u32 = 1024;
/// Device: 65 536 `CuePoint`s.
const MKV_MAX_CUES_DEVICE: u32 = 65_536;
/// Server: 1 048 576 `CuePoint`s.
const MKV_MAX_CUES_SERVER: u32 = 1 << 20;
/// Headend: 16 777 216 `CuePoint`s.
const MKV_MAX_CUES_HEADEND: u32 = 1 << 24;
/// Embedded: 1024 Cluster headers retained for a cue-less seek, the `isobmff`
/// Embedded item count.
const MKV_MAX_CLUSTERS_EMBEDDED: u32 = 1024;
/// Device: 65 536 Cluster headers retained.
const MKV_MAX_CLUSTERS_DEVICE: u32 = 65_536;
/// Server: 1 048 576 Cluster headers retained.
const MKV_MAX_CLUSTERS_SERVER: u32 = 1 << 20;
/// Headend: 16 777 216 Cluster headers retained.
const MKV_MAX_CLUSTERS_HEADEND: u32 = 1 << 24;
/// Embedded: 1 MiB scanned for the next level-1 id, the `isobmff` Embedded
/// resync scan.
const MKV_MAX_RESYNC_BYTES_EMBEDDED: u64 = MIB;
/// Device: 64 MiB scanned for the next level-1 id.
const MKV_MAX_RESYNC_BYTES_DEVICE: u64 = 64 * MIB;
/// Server: 256 MiB scanned for the next level-1 id.
const MKV_MAX_RESYNC_BYTES_SERVER: u64 = 256 * MIB;
/// Headend: 1 GiB scanned for the next level-1 id.
const MKV_MAX_RESYNC_BYTES_HEADEND: u64 = 1024 * MIB;

/// Hostile-input caps for the element walker and typed parsers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Element-tree depth (the Segment, its masters, nested
    /// `ChapterAtom`/`SimpleTag`, and their leaves).
    max_depth: u32,
    /// Size of one element body a caller must hold whole: a
    /// `SimpleBlock`/`Block` (its frames are read through one range) and any
    /// leaf the reader requests. A master the reader walks without buffering
    /// (`Segment`, `Cluster`, `BlockGroup`) and an element it skips
    /// (`Chapters`, `Tags`, `Attachments`, `Void`) are never judged by it.
    max_element_bytes: u64,
    /// Children in one master element.
    max_children: u32,
    /// Bytes of one buffered level-1 master element (`SeekHead`, `Info`,
    /// `Tracks`, `Cues`) and of the `EBML` header.
    max_master_bytes: u64,
    /// Tracks in one Segment.
    max_tracks: u32,
    /// Frames one laced Block may carry (RFC 9559 §12: the count byte caps it
    /// at 256).
    max_lace_frames: u32,
    /// `CuePoint` entries held for seeking.
    max_cues: u32,
    /// Cluster headers retained for a cue-less seek of a seekable source (a
    /// forward-only source retains none).
    max_clusters: u32,
    /// Bytes of one Block header prefetch.
    max_block_header_bytes: u64,
    /// Bytes one reader demand may ask a driver to hand over at once.
    max_read_bytes: u64,
    /// Bytes a permissive reader scans for the next level-1 id before it gives
    /// up.
    max_resync_bytes: u64,
}

impl Limits {
    /// The [`Profile`] preset: every cap is a documented constant of this
    /// module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            max_depth: MKV_MAX_DEPTH,
            max_element_bytes: MKV_MAX_ELEMENT_BYTES,
            max_children: profile.select(
                MKV_MAX_CHILDREN_EMBEDDED,
                MKV_MAX_CHILDREN_DEVICE,
                MKV_MAX_CHILDREN_SERVER,
                MKV_MAX_CHILDREN_HEADEND,
            ),
            max_master_bytes: MKV_MAX_MASTER_BYTES,
            max_tracks: MKV_MAX_TRACKS,
            max_lace_frames: MKV_MAX_LACE_FRAMES,
            max_cues: profile.select(
                MKV_MAX_CUES_EMBEDDED,
                MKV_MAX_CUES_DEVICE,
                MKV_MAX_CUES_SERVER,
                MKV_MAX_CUES_HEADEND,
            ),
            max_clusters: profile.select(
                MKV_MAX_CLUSTERS_EMBEDDED,
                MKV_MAX_CLUSTERS_DEVICE,
                MKV_MAX_CLUSTERS_SERVER,
                MKV_MAX_CLUSTERS_HEADEND,
            ),
            max_block_header_bytes: MKV_MAX_BLOCK_HEADER_BYTES,
            max_read_bytes: MKV_MAX_READ_BYTES,
            max_resync_bytes: profile.select(
                MKV_MAX_RESYNC_BYTES_EMBEDDED,
                MKV_MAX_RESYNC_BYTES_DEVICE,
                MKV_MAX_RESYNC_BYTES_SERVER,
                MKV_MAX_RESYNC_BYTES_HEADEND,
            ),
        }
    }

    /// The one preset for file pipelines (multimux file input, the transmux
    /// CLI and the test-harness collector): each cap is the larger of the
    /// headend profile's and the file reader's former local bound.
    #[must_use]
    pub const fn for_file_pipeline(profile: Profile) -> Self {
        let mut limits = Self::for_profile(profile);
        limits.max_element_bytes = MKV_MAX_FILE_ELEMENT_BYTES;
        limits
    }

    /// Set the maximum element-tree depth.
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Set the maximum size of one element body a caller holds whole
    /// (see the type documentation).
    #[must_use]
    pub const fn with_max_element_bytes(mut self, max_element_bytes: u64) -> Self {
        self.max_element_bytes = max_element_bytes;
        self
    }

    /// Set the maximum children in one master element.
    #[must_use]
    pub const fn with_max_children(mut self, max_children: u32) -> Self {
        self.max_children = max_children;
        self
    }

    /// The maximum element-tree depth.
    #[must_use]
    pub const fn max_depth(&self) -> u32 {
        self.max_depth
    }

    /// The maximum size of one element body a caller holds whole.
    #[must_use]
    pub const fn max_element_bytes(&self) -> u64 {
        self.max_element_bytes
    }

    /// The maximum children in one master element.
    #[must_use]
    pub const fn max_children(&self) -> u32 {
        self.max_children
    }

    /// Set the maximum bytes of one buffered level-1 master element.
    #[must_use]
    pub const fn with_max_master_bytes(mut self, max_master_bytes: u64) -> Self {
        self.max_master_bytes = max_master_bytes;
        self
    }

    /// Set the maximum tracks in one Segment.
    #[must_use]
    pub const fn with_max_tracks(mut self, max_tracks: u32) -> Self {
        self.max_tracks = max_tracks;
        self
    }

    /// Set the maximum frames one laced Block may carry.
    #[must_use]
    pub const fn with_max_lace_frames(mut self, max_lace_frames: u32) -> Self {
        self.max_lace_frames = max_lace_frames;
        self
    }

    /// Set the maximum `CuePoint` entries held for seeking.
    #[must_use]
    pub const fn with_max_cues(mut self, max_cues: u32) -> Self {
        self.max_cues = max_cues;
        self
    }

    /// Set the maximum Cluster headers retained for a cue-less seek.
    #[must_use]
    pub const fn with_max_clusters(mut self, max_clusters: u32) -> Self {
        self.max_clusters = max_clusters;
        self
    }

    /// Set the maximum bytes of one Block header prefetch.
    #[must_use]
    pub const fn with_max_block_header_bytes(mut self, max_block_header_bytes: u64) -> Self {
        self.max_block_header_bytes = max_block_header_bytes;
        self
    }

    /// Set the maximum bytes one reader demand may ask a driver for at once.
    #[must_use]
    pub const fn with_max_read_bytes(mut self, max_read_bytes: u64) -> Self {
        self.max_read_bytes = max_read_bytes;
        self
    }

    /// Set the maximum bytes a permissive reader scans for the next level-1 id.
    #[must_use]
    pub const fn with_max_resync_bytes(mut self, max_resync_bytes: u64) -> Self {
        self.max_resync_bytes = max_resync_bytes;
        self
    }

    /// The maximum bytes of one buffered level-1 master element.
    #[must_use]
    pub const fn max_master_bytes(&self) -> u64 {
        self.max_master_bytes
    }

    /// The maximum tracks in one Segment.
    #[must_use]
    pub const fn max_tracks(&self) -> u32 {
        self.max_tracks
    }

    /// The maximum frames one laced Block may carry.
    #[must_use]
    pub const fn max_lace_frames(&self) -> u32 {
        self.max_lace_frames
    }

    /// The maximum `CuePoint` entries held for seeking.
    #[must_use]
    pub const fn max_cues(&self) -> u32 {
        self.max_cues
    }

    /// The maximum Cluster headers retained for a cue-less seek.
    #[must_use]
    pub const fn max_clusters(&self) -> u32 {
        self.max_clusters
    }

    /// The maximum bytes of one Block header prefetch.
    #[must_use]
    pub const fn max_block_header_bytes(&self) -> u64 {
        self.max_block_header_bytes
    }

    /// The maximum bytes one reader demand may ask a driver for at once.
    #[must_use]
    pub const fn max_read_bytes(&self) -> u64 {
        self.max_read_bytes
    }

    /// The maximum bytes a permissive reader scans for the next level-1 id.
    #[must_use]
    pub const fn max_resync_bytes(&self) -> u64 {
        self.max_resync_bytes
    }
}

#[cfg(test)]
pub(crate) fn test_limits() -> Limits {
    Limits::for_profile(Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(1 << 20)
        .with_max_children(1 << 10)
        .with_max_master_bytes(1 << 20)
        .with_max_tracks(16)
        .with_max_lace_frames(256)
        .with_max_cues(1 << 10)
        .with_max_clusters(1 << 10)
        .with_max_block_header_bytes(1 << 10)
        .with_max_read_bytes(1 << 10)
        .with_max_resync_bytes(1 << 10)
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    #[test]
    fn element_caps_are_equal_on_every_profile() {
        let all = Profile::ALL.map(Limits::for_profile);
        for l in &all {
            assert_eq!(l.max_depth(), 32);
            assert_eq!(l.max_element_bytes(), 64 << 20);
            assert_eq!(l.max_master_bytes(), 16 << 20);
            assert_eq!(l.max_tracks(), 256);
            assert_eq!(l.max_lace_frames(), 256);
            assert_eq!(l.max_block_header_bytes(), 64 << 10);
            assert_eq!(l.max_read_bytes(), 1 << 20);
        }
    }

    #[test]
    fn held_counts_grow_with_the_profile() {
        let [e, d, s, h] = Profile::ALL.map(Limits::for_profile);
        assert_eq!(
            [
                e.max_children(),
                d.max_children(),
                s.max_children(),
                h.max_children()
            ],
            [1 << 16, 1 << 20, 1 << 24, 1 << 30]
        );
        assert_eq!(
            [e.max_cues(), d.max_cues(), s.max_cues(), h.max_cues()],
            [1024, 65_536, 1 << 20, 1 << 24]
        );
        assert_eq!(
            [
                e.max_clusters(),
                d.max_clusters(),
                s.max_clusters(),
                h.max_clusters()
            ],
            [1024, 65_536, 1 << 20, 1 << 24]
        );
        assert_eq!(
            [
                e.max_resync_bytes(),
                d.max_resync_bytes(),
                s.max_resync_bytes(),
                h.max_resync_bytes()
            ],
            [1 << 20, 64 << 20, 256 << 20, 1 << 30]
        );
    }

    #[test]
    fn file_pipeline_uses_the_larger_caps() {
        let limits = Limits::for_file_pipeline(Profile::Headend);
        assert_eq!(limits.max_element_bytes(), 256 * MIB);
        assert_eq!(limits.max_children(), 1 << 30);
        assert_eq!(limits.max_cues(), 1 << 24);
        assert_eq!(limits.max_clusters(), 1 << 24);
        assert_eq!(limits.max_resync_bytes(), 1 << 30);
    }
}
