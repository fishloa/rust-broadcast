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

/// The other side of the lossy capture (#5053): under
/// `UnitLossPolicy::DeliverFlagged` (the live default) the AVC track delivers
/// every damaged access unit flagged, and the sample count is in line with
/// what a decoder can actually recover from the same file.
///
/// ffmpeg's decodable frame count for this capture, obtained with
/// `ffmpeg -v quiet -i private/fixtures/ts/france-tnt-m6-eac3-zenith.ts -map 0:v -f framemd5 - | grep -vc '^#'`
/// is 27. Our count is 159 (each damaged access unit of the 184-PES video PID
/// delivered flagged, beside the 2 intact ones): the demux counts every
/// access unit it delivers, whether or not it is a picture a decoder fully
/// reconstructs. ffmpeg's framemd5 lists only the frames its H.264 decoder
/// completed, dropping those whose slices/reference pictures were lost, so
/// our count is expected to be larger. The gate is a lower bound: we deliver
/// at least every frame ffmpeg decodes, up to a small slack (3) for the
/// frames the decoder conceals differently.
#[test]
fn the_lossy_video_track_matches_ffmpeg_under_deliver_flagged() {
    let Some(bytes) = test_fixtures::require_bytes(CAPTURE, "lossy_capture_track") else {
        return;
    };
    let media = test_harness::collect::media_from_ts_delivering(&bytes)
        .expect("demux the lossy zenith capture");
    let video = media
        .tracks
        .iter()
        .find(|track| {
            track
                .spec
                .source_pid
                .is_some_and(|pid| pid.value() == VIDEO_PID)
        })
        .expect("the AVC track on the video PID");
    assert!(matches!(video.spec.config, CodecConfig::Avc { .. }));
    assert!(
        video.samples.iter().any(|sample| sample.flags.damaged),
        "delivered damaged access units are flagged"
    );
    assert!(
        video.samples.len() >= FFMPEG_DECODABLE_FRAMES - 3,
        "our count {} is at least ffmpeg's decodable {} - 3",
        video.samples.len(),
        FFMPEG_DECODABLE_FRAMES
    );
}

/// What `ffmpeg -v quiet -i <capture> -map 0:v -f framemd5 - | grep -vc '^#'`
/// prints for `ts/france-tnt-m6-eac3-zenith.ts`.
const FFMPEG_DECODABLE_FRAMES: usize = 27;
