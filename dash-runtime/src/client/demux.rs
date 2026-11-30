//! fMP4 demux of one Representation's init and media segments through the
//! streaming MP4 stage (ISO/IEC 14496-12:2026), over `transmux`'s
//! [`SegmentDemux`]: the init is fed once and each segment is fed to the same
//! stage, never concatenated with it.
//!
//! A segment the stage refuses leaves the stage unusable, so the caller drops
//! it ([`SegmentStage`] is recreated from the init) and the next segment of the
//! same Representation demuxes as usual. A segment the reader merely tolerates
//! costs only itself: its fault arrives as the reader's one
//! [`transmux::DemuxEvent::Damage`] and the following segment continues under
//! the same init.

use transmux::segment_demux::{ProtectedTracks, SegmentDemux};
use transmux::{Sample, SkippedTrack, TrackSpec};

/// The samples of one segment, by the `tkhd.track_ID` of the init they were
/// demuxed with.
#[derive(Debug)]
pub(crate) struct Staged {
    pub(crate) tracks: Vec<(u32, Vec<Sample>)>,
    pub(crate) damaged: usize,
    pub(crate) skipped: Vec<SkippedTrack>,
    /// Every damage report the reader published for this segment, in order.
    pub(crate) damage: Vec<broadcast_core::damage::Damage>,
}

impl From<transmux::segment_demux::SegmentOutput> for Staged {
    fn from(output: transmux::segment_demux::SegmentOutput) -> Self {
        Staged {
            tracks: output
                .tracks
                .into_iter()
                .map(|(track_id, samples)| (track_id.value(), samples))
                .collect(),
            damaged: output.damaged,
            skipped: output.skipped,
            damage: output.damage,
        }
    }
}

/// The modelled tracks of an Initialization Segment, and what the demuxer
/// left out.
pub(crate) struct InitInfo {
    pub(crate) specs: Vec<TrackSpec>,
    pub(crate) skipped: Vec<SkippedTrack>,
}

impl InitInfo {
    /// The same tracks read from a `segment_demux::SegmentDemux` over `init`:
    /// `init_tracks` is that stage's own track set (the init's `moov` as the
    /// reader mapped it).
    fn from_stage(init: &[u8]) -> Result<Self, transmux::Error> {
        let stage = SegmentDemux::new(init, ProtectedTracks::Report)?;
        Ok(InitInfo {
            specs: stage.init_tracks(),
            skipped: Vec::new(),
        })
    }
}

/// The track specs of an Initialization Segment, read from the stage as soon
/// as its `moov` is parsed.
pub(crate) fn init_info(init: &[u8]) -> Result<InitInfo, transmux::Error> {
    InitInfo::from_stage(init)
}

/// One Representation's long-lived demux stage: the init is fed once and each
/// media segment follows it.
pub(crate) struct SegmentStage {
    demux: SegmentDemux,
    init_events: Staged,
}

impl SegmentStage {
    /// A stage with `init` fed, ready for its first media segment.
    pub(crate) fn new(init: &[u8]) -> Result<Self, transmux::Error> {
        let demux = SegmentDemux::new(init, ProtectedTracks::Report)?;
        Ok(Self {
            demux,
            init_events: Staged {
                tracks: Vec::new(),
                damaged: 0,
                skipped: Vec::new(),
                damage: Vec::new(),
            },
        })
    }

    /// Feed one media segment and return its samples.
    pub(crate) fn demux(&mut self, segment: &[u8]) -> Result<Staged, transmux::Error> {
        self.demux.segment(segment).map(Staged::from)
    }

    /// The reports the init segment produced, handed over once: a caller that
    /// keeps the stage reads them here instead of again in every segment.
    pub(crate) fn take_init_events(&mut self) -> Staged {
        core::mem::replace(
            &mut self.init_events,
            Staged {
                tracks: Vec::new(),
                damaged: 0,
                skipped: Vec::new(),
                damage: Vec::new(),
            },
        )
    }
}
