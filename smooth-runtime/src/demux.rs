//! One streaming MP4 demux stage per Smooth stream: the init segment is fed
//! once and every media segment after it, never concatenated with it.
//!
//! The stage is `transmux`'s [`segment_demux::SegmentDemux`], an `Mp4Demux`
//! in sequential mode (streaming-first design §4.2, §4.4): it keeps the
//! `moov` it parsed and reads each media segment in turn, closed by
//! `Mp4Input::SegmentEnd`, so a damaged segment costs only itself.
//! This module shapes its folded events into the tracks and samples the
//! client and the origin already shaped their outputs from. A fault reaches
//! the player as the reader's one `DemuxEvent::Damage`; the demuxer's
//! `DemuxEvent::InputDegraded` signal only marks the segment as damaged.

use broadcast_core::ids::TrackId;
use transmux::segment_demux::{self, SegmentEvents, TrackChange};
use transmux::{Sample, TrackSpec};

/// One demuxed track: its identity/config plus the segment's samples. Smooth
/// owns this per-segment shape; `transmux` has no whole-track type.
pub(crate) struct Track {
    pub(crate) spec: TrackSpec,
    pub(crate) samples: Vec<Sample>,
}

impl Track {
    fn new(spec: TrackSpec, samples: Vec<Sample>) -> Self {
        Self { spec, samples }
    }
}

/// A stream's demux stage, with the track set it has resolved so far.
pub(crate) struct SegmentDemux {
    init: Vec<u8>,
    limits: isobmff::Limits,
    stage: segment_demux::SegmentDemux,
    specs: Vec<(TrackId, TrackSpec)>,
    poisoned: Option<transmux::Error>,
    /// Reports the reader published while the init segment was read; they
    /// belong to the first media segment's output.
    init_damage: Vec<broadcast_core::damage::Damage>,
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
    pub(crate) fn new(init: &[u8], limits: isobmff::Limits) -> Result<Self, transmux::Error> {
        let (stage, init_events) = segment_demux::SegmentDemux::new(init, limits)?;
        Ok(Self {
            init: init.to_vec(),
            limits,
            stage,
            specs: Vec::new(),
            poisoned: None,
            init_damage: init_events.damage,
        })
    }

    /// Feed one media segment and drain what it produced.
    ///
    /// A damaged segment, or one the stage refuses, costs only itself: the
    /// stage is rebuilt from the same init, so the next segment demuxes
    /// normally.
    pub(crate) fn segment(&mut self, body: &[u8]) -> Result<DemuxedSegment, transmux::Error> {
        if let Some(error) = &self.poisoned {
            return Err(error.clone());
        }
        match self.stage.segment(body) {
            Ok(events) => {
                let segment = self.collect(events);
                if segment.damaged {
                    self.restart();
                }
                Ok(segment)
            }
            Err(error) => {
                self.restart();
                Err(error)
            }
        }
    }

    fn restart(&mut self) {
        match segment_demux::SegmentDemux::new(&self.init, self.limits) {
            Ok((stage, _)) => {
                self.stage = stage;
                self.specs.clear();
            }
            Err(error) => self.poisoned = Some(error),
        }
    }

    fn collect(&mut self, events: SegmentEvents) -> DemuxedSegment {
        let SegmentEvents {
            changes,
            mut samples,
            damaged,
            damage: segment_damage,
            ..
        } = events;
        for change in changes {
            match change {
                TrackChange::Added(spec) => match self.position(spec.track_id) {
                    Some(at) => self.specs[at].1 = spec,
                    None => self.specs.push((spec.track_id, spec)),
                },
                TrackChange::Updated(spec) => {
                    if let Some(at) = self.position(spec.track_id) {
                        self.specs[at].1 = spec;
                    }
                }
                _ => {}
            }
        }
        let mut damage = core::mem::take(&mut self.init_damage);
        damage.extend(segment_damage);
        let tracks = self
            .specs
            .iter()
            .map(|(id, spec)| {
                let taken = samples
                    .iter()
                    .position(|(sample_id, _)| sample_id == id)
                    .map(|at| samples.swap_remove(at).1)
                    .unwrap_or_default();
                Track::new(spec.clone(), taken)
            })
            .collect();
        DemuxedSegment {
            tracks,
            damaged: damaged > 0,
            damage,
        }
    }

    fn position(&self, id: TrackId) -> Option<usize> {
        self.specs.iter().position(|(spec_id, _)| *spec_id == id)
    }
}
