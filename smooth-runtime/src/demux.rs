//! One streaming MP4 demux stage per Smooth stream: the init segment is fed
//! once and every media segment after it, never concatenated with it.
//!
//! The stage is [`Mp4Demux`] in sequential mode (streaming-first design §4.2,
//! §4.4): it keeps the `moov` it parsed and reads each media segment in turn,
//! closed by [`Mp4Input::SegmentEnd`], so a damaged segment costs only itself.
//! This module folds its [`DemuxEvent`]s into the tracks and samples the
//! client and the origin already shaped their outputs from. A fault reaches
//! the player as the reader's one [`DemuxEvent::Damage`]; the demuxer's
//! [`DemuxEvent::InputDegraded`] signal only marks the segment as damaged.

use transmux::segment_demux::{ProtectedTracks, SegmentOutput};
use transmux::{Sample, TrackId, TrackSpec};

/// One demuxed track: its identity/config plus the segment's samples.
pub(crate) struct Track {
    pub(crate) spec: TrackSpec,
    pub(crate) samples: Vec<Sample>,
}

impl Track {
    fn new(spec: TrackSpec, samples: Vec<Sample>) -> Self {
        Self { spec, samples }
    }
}

/// A stream's demux stage: [`SegmentDemux`] over this module's [`Track`]
/// shape, with the track set it has resolved so far.
pub(crate) struct SegmentDemux {
    demux: transmux::segment_demux::SegmentDemux,
    specs: Vec<TrackSpec>,
}

/// The tracks and samples one fed segment produced.
pub(crate) struct DemuxedSegment {
    pub(crate) tracks: Vec<Track>,
    pub(crate) damaged: bool,
    /// Every damage report the reader published for this segment, in order.
    pub(crate) damage: Vec<broadcast_core::damage::Damage>,
}

impl SegmentDemux {
    /// A stage fed `init` once, as one unit. Every later [`Self::segment`]
    /// call feeds one media segment under that init.
    pub(crate) fn new(init: &[u8]) -> Result<Self, transmux::Error> {
        let demux = transmux::segment_demux::SegmentDemux::new(init, ProtectedTracks::Keep)?;
        Ok(Self {
            specs: demux.init_tracks(),
            demux,
        })
    }

    /// Feed one media segment and drain what it produced.
    ///
    /// A damaged segment, or one the stage refuses, costs only itself: the
    /// stage is rebuilt from the same init, so the next segment demuxes
    /// normally.
    pub(crate) fn segment(&mut self, body: &[u8]) -> Result<DemuxedSegment, transmux::Error> {
        let SegmentOutput {
            tracks,
            damaged,
            damage,
            ..
        } = self.demux.segment(body)?;
        self.observe(tracks, damaged, damage)
    }

    fn observe(
        &mut self,
        samples: Vec<(TrackId, Vec<Sample>)>,
        damaged: usize,
        damage: Vec<broadcast_core::damage::Damage>,
    ) -> Result<DemuxedSegment, transmux::Error> {
        let tracks = self
            .specs
            .iter()
            .map(|spec| {
                let taken = samples
                    .iter()
                    .position(|(id, _)| *id == spec.track_id)
                    .map(|at| samples[at].1.clone())
                    .unwrap_or_default();
                Track::new(spec.clone(), taken)
            })
            .collect();
        Ok(DemuxedSegment {
            tracks,
            damaged: damaged > 0,
            damage,
        })
    }
}
