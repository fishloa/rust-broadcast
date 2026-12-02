//! fMP4 demux of one Representation's init and media segments through
//! `transmux`'s [`SegmentDemux`] (ISO/IEC 14496-12:2026): the init is fed once
//! and each segment is fed to the same stage, never concatenated with it.
//!
//! A segment the stage refuses leaves the stage unusable, so the caller drops
//! it ([`SegmentStage`] is recreated from the init) and the next segment of the
//! same Representation demuxes as usual. A segment the reader merely tolerates
//! costs only itself: its fault arrives as the reader's one
//! `DemuxEvent::Damage` and the following segment continues under the same
//! init.

use std::collections::BTreeSet;

use transmux::segment_demux::{SegmentDemux, SegmentEvents, TrackChange, skipped_from_reason};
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

/// The modelled tracks of an Initialization Segment, and what the demuxer
/// left out.
pub(crate) struct InitInfo {
    pub(crate) specs: Vec<TrackSpec>,
    pub(crate) skipped: Vec<SkippedTrack>,
}

/// What one drain of the stage's events yields.
#[derive(Default)]
struct Collected {
    tracks: Vec<(u32, Vec<Sample>)>,
    skipped: Vec<SkippedTrack>,
    damaged: usize,
    damage: Vec<broadcast_core::damage::Damage>,
}

impl Collected {
    fn take(&mut self, events: SegmentEvents, skip: &BTreeSet<u32>) {
        for change in events.changes {
            if let TrackChange::Abandoned { track_id, reason } = change {
                self.skipped.push(skipped_from_reason(reason, track_id));
            }
        }
        for (track_id, samples) in events.samples {
            let id = track_id.value();
            if !skip.contains(&id) {
                self.tracks.push((id, samples));
            }
        }
        self.damaged = self.damaged.saturating_add(events.damaged);
        self.damage.extend(events.damage);
    }
}

/// Split an init's tracks into those this client can carry and the CENC/CBCS
/// ones it cannot. A track with `TrackSpec::protection` is sample-encrypted;
/// this client decrypts AES-128 HLS/DASH segments only, so the track is
/// reported and left out.
fn split_encrypted(specs: Vec<TrackSpec>) -> (Vec<TrackSpec>, Vec<SkippedTrack>) {
    let mut kept = Vec::with_capacity(specs.len());
    let mut encrypted = Vec::new();
    for spec in specs {
        match encrypted_data_track(&spec) {
            Some(track) => encrypted.push(track),
            None => kept.push(spec),
        }
    }
    (kept, encrypted)
}

fn encrypted_data_track(spec: &TrackSpec) -> Option<SkippedTrack> {
    spec.protection.as_ref()?;
    let fourcc = if spec.config.is_audio() {
        "enca"
    } else {
        "encv"
    };
    let mut skipped = SkippedTrack::new(
        fourcc.to_string(),
        String::from("CENC/CBCS sample encryption is not supported by this client"),
    );
    skipped.track_id = Some(spec.track_id);
    Some(skipped)
}

/// The track specs of an Initialization Segment, read from the stage as soon
/// as its `moov` is parsed (no `finish`).
pub(crate) fn init_info(init: &[u8], limits: isobmff::Limits) -> Result<InitInfo, transmux::Error> {
    let (demux, events) = SegmentDemux::new(init, limits)?;
    let mut collected = Collected::default();
    collected.take(events, &BTreeSet::new());
    let (specs, encrypted) = split_encrypted(demux.init_tracks().cloned().collect());
    collected.skipped.extend(encrypted);
    Ok(InitInfo {
        specs,
        skipped: collected.skipped,
    })
}

/// One Representation's long-lived demux stage: the init is fed once and each
/// media segment follows it, closed by `Mp4Input::SegmentEnd`.
pub(crate) struct SegmentStage {
    demux: SegmentDemux,
    init_events: Collected,
    skipped_tracks: BTreeSet<u32>,
}

impl SegmentStage {
    /// A stage with `init` fed, ready for its first media segment.
    pub(crate) fn new(init: &[u8], limits: isobmff::Limits) -> Result<Self, transmux::Error> {
        let (demux, events) = SegmentDemux::new(init, limits)?;
        let (_specs, encrypted) = split_encrypted(demux.init_tracks().cloned().collect());
        let skipped_tracks: BTreeSet<u32> = encrypted
            .iter()
            .filter_map(|track| track.track_id.map(broadcast_core::ids::TrackId::value))
            .collect();
        let mut init_events = Collected::default();
        init_events.take(events, &skipped_tracks);
        init_events.skipped.extend(encrypted);
        Ok(Self {
            demux,
            init_events,
            skipped_tracks,
        })
    }

    /// Feed one media segment and return its samples.
    pub(crate) fn demux(&mut self, segment: &[u8]) -> Result<Staged, transmux::Error> {
        let events = self.demux.segment(segment)?;
        let mut collected = Collected::default();
        collected.take(events, &self.skipped_tracks);
        let mut damage = self.init_events.damage.clone();
        damage.extend(collected.damage);
        let mut skipped = self.init_events.skipped.clone();
        skipped.extend(collected.skipped);
        Ok(Staged {
            tracks: collected.tracks,
            damaged: self.init_events.damaged.saturating_add(collected.damaged),
            skipped,
            damage,
        })
    }

    /// The reports the init segment produced, handed over once: a caller that
    /// keeps the stage reads them here instead of again in every segment.
    #[cfg(feature = "server")]
    pub(crate) fn take_init_events(&mut self) -> Staged {
        let init = std::mem::take(&mut self.init_events);
        Staged {
            tracks: init.tracks,
            damaged: init.damaged,
            skipped: init.skipped,
            damage: init.damage,
        }
    }
}
