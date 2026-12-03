//! Hostile-input caps for the element walker and typed parsers.
//!
//! A crate that allocates whatever a downloaded file claims is not safe to hand
//! a download. Every depth, count or size this crate reads from input is
//! checked against one of these caps before anything is allocated from it, so a
//! hostile header can only ever produce a typed
//! [`Error::LimitExceeded`](crate::Error), never an allocation it dictates.
//!
//! Every number is the caller's: [`Limits::new`] takes a [`LimitValues`] with no
//! default for any field, and the [`with_*`](Limits::with_max_depth) builders
//! adjust one afterwards.

/// The value of every cap. A caller states each one: this crate holds no
/// default for any of them, because what a hostile download may cost is the
/// application's policy, not a number a library can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitValues {
    /// Maximum element-tree depth (the Segment, its masters, nested
    /// `ChapterAtom`/`SimpleTag`, and their leaves).
    pub max_depth: u32,
    /// Maximum size of one element body a caller must hold whole: a
    /// `SimpleBlock`/`Block` (its frames are read through one range) and any
    /// leaf the reader requests. A master the reader walks without buffering
    /// (`Segment`, `Cluster`, `BlockGroup`) and an element it skips
    /// (`Chapters`, `Tags`, `Attachments`, `Void`) are never judged by it.
    pub max_element_bytes: u64,
    /// Maximum children in one master element.
    pub max_children: u32,
    /// Maximum bytes of one buffered level-1 master element (`SeekHead`,
    /// `Info`, `Tracks`, `Cues`) and of the `EBML` header.
    pub max_master_bytes: u64,
    /// Maximum tracks in one Segment.
    pub max_tracks: u32,
    /// Maximum frames one laced Block may carry (RFC 9559 §12: the count byte
    /// caps it at 256).
    pub max_lace_frames: u32,
    /// Maximum `CuePoint` entries held for seeking.
    pub max_cues: u32,
    /// Maximum Cluster headers retained for a cue-less seek of a seekable
    /// source (a forward-only source retains none).
    pub max_clusters: u32,
    /// Maximum bytes of one Block header prefetch.
    pub max_block_header_bytes: u64,
    /// Maximum bytes one reader demand may ask a driver to hand over at once.
    pub max_read_bytes: u64,
    /// Maximum bytes a permissive reader scans for the next level-1 id before
    /// it gives up.
    pub max_resync_bytes: u64,
}

/// Hostile-input caps for the element walker and typed parsers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    max_depth: u32,
    max_element_bytes: u64,
    max_children: u32,
    max_master_bytes: u64,
    max_tracks: u32,
    max_lace_frames: u32,
    max_cues: u32,
    max_clusters: u32,
    max_block_header_bytes: u64,
    max_read_bytes: u64,
    max_resync_bytes: u64,
}

impl Limits {
    /// The cap set the caller states.
    #[must_use]
    pub const fn new(values: LimitValues) -> Self {
        Self {
            max_depth: values.max_depth,
            max_element_bytes: values.max_element_bytes,
            max_children: values.max_children,
            max_master_bytes: values.max_master_bytes,
            max_tracks: values.max_tracks,
            max_lace_frames: values.max_lace_frames,
            max_cues: values.max_cues,
            max_clusters: values.max_clusters,
            max_block_header_bytes: values.max_block_header_bytes,
            max_read_bytes: values.max_read_bytes,
            max_resync_bytes: values.max_resync_bytes,
        }
    }

    /// Set the maximum element-tree depth.
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Set the maximum size of one element body a caller holds whole
    /// (see [`LimitValues::max_element_bytes`]).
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
    Limits::new(LimitValues {
        max_depth: 32,
        max_element_bytes: 1 << 20,
        max_children: 1 << 10,
        max_master_bytes: 1 << 20,
        max_tracks: 16,
        max_lace_frames: 256,
        max_cues: 1 << 10,
        max_clusters: 1 << 10,
        max_block_header_bytes: 1 << 10,
        max_read_bytes: 1 << 10,
        max_resync_bytes: 1 << 10,
    })
}
