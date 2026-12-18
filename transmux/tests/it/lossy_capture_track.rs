//! A lossy capture keeps the tracks whose access units are all damaged: the
//! parameter sets a damaged H.264/HEVC access unit carries still resolve a
//! track that is probing (#5048, issue G1).
//!
//! `ts/france-tnt-m6-eac3-zenith.ts` (private) lost TS packets throughout: on
//! its video PID every PES crosses a continuity gap, so under the default
//! `UnitLossPolicy::Drop` every unit is discarded and none is delivered as a
//! sample. The track on that PID is still announced, from the parameter sets
//! of the first damaged unit whose bytes reached the demux (the same harvest
//! `origin/main` did); the samples it would have delivered are all dropped.

use transmux::pipeline::CodecConfig;

const CAPTURE: &str = "ts/france-tnt-m6-eac3-zenith.ts";
const VIDEO_PID: u16 = 0x0078;

#[test]
fn a_lossy_capture_still_announces_its_video_track_under_drop() {
    let Some(bytes) = test_fixtures::require_bytes(CAPTURE, "lossy_capture_track") else {
        return;
    };
    let media =
        test_harness::collect::media_from_ts(&bytes).expect("demux the lossy zenith capture");
    let video = media.tracks.iter().find(|track| {
        track
            .spec
            .source_pid
            .is_some_and(|pid| pid.value() == VIDEO_PID)
    });
    let Some(video) = video else {
        let pids: Vec<Option<u16>> = media
            .tracks
            .iter()
            .map(|t| t.spec.source_pid.map(|p| p.value()))
            .collect();
        panic!("no track on video PID {VIDEO_PID:#06x}; tracks: {pids:?}");
    };
    assert!(
        matches!(video.spec.config, CodecConfig::Avc { .. }),
        "PID {VIDEO_PID:#06x} is the AVC track: {:?}",
        video.spec.config.name()
    );
    assert!(
        video.samples.iter().all(|sample| !sample.flags.damaged),
        "under Drop no damaged unit is delivered as a sample"
    );
}
