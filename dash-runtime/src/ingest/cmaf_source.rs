//! The DASH-IF Live Media Ingest Interface-1 producer side (#4882): a
//! stream's tracks, muxed one CMAF track each, handed to a [`CmafSender`].
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §6.2 items 3 and 16f: each video or audio track is one CMAF track, a
//!   switching set of its own; a track of any other kind is not carried.
//! - §6.2 items 10-11: one `transmux` CMAF muxer per track, its fragments
//!   numbered from one and cut before a sync sample once the target
//!   duration has passed, one fragment per CMAF segment.
//! - §6.2 item 6: samples lost before they reached the source are a
//!   discontinuity: each muxer is told, and each track's next segment is
//!   numbered from its `tfdt` again.
//! - §6.2 item 16g: a track announced later is added (and the manifest
//!   sent again), a track removed is dropped, a changed one is replaced.
//!
//! The host reads the samples and performs the requests the sender asks
//! for ([`CmafSource::sender`]).

use std::collections::HashMap;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{CmafMuxStage, FragmentCut, Sample, TrackSpec};

use super::cmaf_sender::{CmafMedia, CmafSender, CmafSenderConfig, CmafTrack};

/// The `Representation@bandwidth` a track declares before its first
/// segment is measured ([`CmafSender::render_manifest`]).
const UNMEASURED_BANDWIDTH: u64 = 1;

/// §6.2 item 11: the `moof` sequence number of a track's first fragment.
const FIRST_FRAGMENT: u32 = 1;

/// One track's muxer, the engine id its output goes to, and the setup it
/// was built for.
struct TrackMux {
    id: String,
    spec: TrackSpec,
    mux: CmafMuxStage,
}

/// What the source refused or dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafSourceEvent {
    /// A track no CMAF track type carries here, or whose muxer refused it.
    TrackSkipped {
        /// The track.
        track: TrackId,
    },
    /// A sample the track's muxer refused.
    SampleRefused {
        /// The track.
        track: TrackId,
    },
}

/// The Interface-1 producer of one live stream session.
pub struct CmafSource {
    sender: CmafSender,
    muxes: HashMap<TrackId, TrackMux>,
    target: Duration,
    limits: isobmff::Limits,
    events: Vec<CmafSourceEvent>,
}

impl std::fmt::Debug for CmafSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CmafSource")
            .field("sender", &self.sender)
            .field("tracks", &self.muxes.len())
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// The engine's view of one track, or `None` for a track no CMAF track type
/// carries here. The id is the media name and the track id (`video1`).
fn cmaf_track(spec: &TrackSpec, target: Duration) -> Option<CmafTrack> {
    let media = if spec.config.is_video() {
        CmafMedia::Video
    } else if spec.config.is_audio() {
        CmafMedia::Audio
    } else {
        return None;
    };
    let id = format!("{}{}", media.name(), spec.track_id.value());
    let track = CmafTrack::new(
        id,
        media,
        spec.timescale.get(),
        target,
        UNMEASURED_BANDWIDTH,
    );
    Some(match transmux::dash::rfc6381_track_codec_string(spec) {
        Ok(codecs) => track.with_codecs(codecs),
        Err(_) => track,
    })
}

/// `ticks` of `timescale` as a duration.
fn ticks_to_duration(ticks: u64, timescale: u32) -> Duration {
    let nanos =
        u128::from(ticks) * Duration::from_secs(1).as_nanos() / u128::from(timescale.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

impl CmafSource {
    /// A session over `specs`, cutting fragments every `target`, each muxer
    /// bounded by `limits`.
    #[must_use]
    pub fn new(
        config: CmafSenderConfig,
        specs: &[TrackSpec],
        target: Duration,
        limits: isobmff::Limits,
        now: Instant,
    ) -> Self {
        let mut source = Self {
            sender: CmafSender::new(config, Vec::new(), now),
            muxes: HashMap::new(),
            target,
            limits,
            events: Vec::new(),
        };
        for spec in specs {
            source.add(spec, now);
        }
        source
    }

    fn add(&mut self, spec: &TrackSpec, now: Instant) {
        let Some(track) = cmaf_track(spec, self.target) else {
            self.events.push(CmafSourceEvent::TrackSkipped {
                track: spec.track_id,
            });
            return;
        };
        let cut = FragmentCut::AnchorKeyframe {
            track: spec.track_id,
            target: self.target,
        };
        let mut mux = CmafMuxStage::new(spec.timescale, cut, FIRST_FRAGMENT, self.limits);
        if mux
            .feed(MuxInput::Track(Box::new(spec.clone())), now)
            .is_err()
        {
            self.events.push(CmafSourceEvent::TrackSkipped {
                track: spec.track_id,
            });
            return;
        }
        let id = track.id.clone();
        self.sender.add_track(track, now);
        self.muxes.insert(
            spec.track_id,
            TrackMux {
                id,
                spec: spec.clone(),
                mux,
            },
        );
    }

    /// The stream's track set now: a new track is added, a removed one
    /// dropped, a changed one replaced.
    pub fn on_tracks(&mut self, specs: &[TrackSpec], now: Instant) {
        let gone: Vec<TrackId> = self
            .muxes
            .iter()
            .filter(|(id, t)| !specs.iter().any(|s| s.track_id == **id && *s == t.spec))
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            if let Some(track) = self.muxes.remove(&id) {
                self.sender.remove_track(&track.id, now);
            }
        }
        for spec in specs {
            if !self.muxes.contains_key(&spec.track_id) {
                self.add(spec, now);
            }
        }
    }

    /// One sample of `track`, in decode order.
    pub fn on_sample(&mut self, track: TrackId, sample: Sample, now: Instant) {
        let Some(state) = self.muxes.get_mut(&track) else {
            return;
        };
        if state
            .mux
            .feed(MuxInput::Sample { track, sample }, now)
            .is_err()
        {
            self.events.push(CmafSourceEvent::SampleRefused { track });
        }
        while let Some(output) = state.mux.poll() {
            match output {
                MuxOutput::Init(bytes) => self.sender.on_header(&state.id, bytes, now),
                MuxOutput::Segment(segment) => {
                    let summary = &segment.summary;
                    let duration = ticks_to_duration(summary.duration, summary.timescale);
                    self.sender
                        .on_segment(&state.id, segment.bytes.clone(), duration, now);
                }
                _ => {}
            }
        }
    }

    /// Samples were lost before they reached the source (§6.2 item 6).
    pub fn on_lost(&mut self, now: Instant) {
        for state in self.muxes.values_mut() {
            let _ = state.mux.feed(MuxInput::Discontinuity { track: None }, now);
            self.sender.on_lost(&state.id);
        }
    }

    /// The sender: the host performs the requests it asks for and hands it
    /// their outcomes.
    pub fn sender(&mut self) -> &mut CmafSender {
        &mut self.sender
    }

    /// The next thing the source refused or dropped, oldest first.
    pub fn next_event(&mut self) -> Option<CmafSourceEvent> {
        (!self.events.is_empty()).then(|| self.events.remove(0))
    }
}
