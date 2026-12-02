//! `StreamingPsDemux` MPEG-2 video gate (C6, #1009) — a Program Stream carrying MPEG-2
//! video (not H.264) must come out as `CodecConfig::Mpeg2Video`, not a garbage
//! `avc1` track built from MPEG-2 slice start codes misread as H.264 NALs.
//!
//! Fixture: `fixtures/ps/ffmpeg-mpeg2video-mp2.ps` — see `fixtures/ps/PROVENANCE.md`
//! for the exact ffmpeg command. Oracle: ffprobe on that same file.

use test_harness::collect::Collected as Media;
use transmux::pipeline::CodecConfig;

fn load_ps() -> Vec<u8> {
    let path = test_fixtures::path("ps/ffmpeg-mpeg2video-mp2.ps");
    std::fs::read(&path).expect("ffmpeg-mpeg2video-mp2.ps fixture must exist")
}

/// Before the C6 fix, `Codec::from_stream_id` mapped every 0xE0-0xEF
/// `stream_id` to H.264 unconditionally: MPEG-2 slice start codes (`0x01`,
/// `0x09`, ...) were misread as an H.264 AUD/SPS/PPS and this test's track 0
/// would come back `CodecConfig::Avc` with nonsense `profile_indication`/
/// `level_indication` bytes lifted from MPEG-2 slice data, or the whole
/// stream would fail to demux at all.
#[test]
fn mpeg2_video_is_not_misidentified_as_h264() {
    let ps = load_ps();
    let media: Media = test_harness::collect::media_from_ps(&ps, 4096).expect("demux must succeed");

    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Mpeg2Video { .. }))
        .unwrap_or_else(|| {
            panic!(
                "expected a Mpeg2Video track, got: {:?}",
                media
                    .tracks
                    .iter()
                    .map(|t| &t.spec.config)
                    .collect::<Vec<_>>()
            )
        });

    // Oracle (ffprobe -show_streams -select_streams v): width=352 height=288.
    let CodecConfig::Mpeg2Video { width, height, .. } = video.spec.config else {
        unreachable!()
    };
    assert_eq!(width, 352, "picture width must match ffprobe oracle");
    assert_eq!(height, 288, "picture height must match ffprobe oracle");

    // Oracle (ffprobe -show_packets -select_streams v | grep -c codec_type=video): 25.
    assert_eq!(
        video.samples.len(),
        25,
        "25 video access units (ffprobe oracle)"
    );

    // Oracle (ffprobe -show_packets -select_streams v | grep -c flags=K): 3.
    let syncs = video.samples.iter().filter(|s| s.flags.is_sync).count();
    assert_eq!(syncs, 3, "3 keyframes (ffprobe oracle)");

    // No H.264/AVC track was built from this MPEG-2 video stream_id.
    assert!(
        !media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Avc { .. })),
        "must not also emit a garbage AVC track for the MPEG-2 video stream"
    );
}

const MP2_PACKETS: usize = 39;
const MP2_SAMPLE_RATE: u32 = 44_100;
const MP2_FIRST_PTS_90K: i64 = 47_618;
const MP2_CHANNELS: u16 = 1;

/// The `0xC0` MPEG-1 audio stream of the same Program Stream is a track of its
/// own: layer II at 44.1 kHz mono, 39 frames, the first at PTS 47618 (ffprobe
/// `-show_packets -select_streams a`), and the same samples whatever the chunk
/// size the demuxer is fed.
#[test]
fn mpeg_audio_stream_is_a_track_with_its_frames() {
    let ps = load_ps();
    let media = test_harness::collect::media_from_ps(&ps, 4096).expect("demux must succeed");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::MpegAudio { .. }))
        .expect("the 0xC0 stream is announced as MPEG audio");
    let CodecConfig::MpegAudio {
        layer,
        channel_count,
        sample_rate,
        ..
    } = &audio.spec.config
    else {
        unreachable!()
    };
    assert_eq!(layer.number(), 2, "layer II");
    assert_eq!(*channel_count, MP2_CHANNELS);
    assert_eq!(*sample_rate, MP2_SAMPLE_RATE);
    assert_eq!(
        audio.samples.len(),
        MP2_PACKETS,
        "39 audio frames (ffprobe)"
    );
    let first = audio.samples[0].timing.and_then(|timing| timing.pts());
    let scale = i64::from(audio.spec.timescale.get());
    let first = first.expect("the first frame is stamped");
    assert!(
        (first - MP2_FIRST_PTS_90K * scale / 90_000).abs() <= 1,
        "first frame at {first} ticks of {scale}, ffprobe says {MP2_FIRST_PTS_90K} at 90 kHz"
    );

    let byte_wise = test_harness::collect::media_from_ps(&ps, 1).expect("demux byte by byte");
    let again = byte_wise
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::MpegAudio { .. }))
        .expect("announced when fed one byte at a time");
    assert_eq!(again.samples.len(), audio.samples.len());
    for (a, b) in again.samples.iter().zip(&audio.samples) {
        assert_eq!(a.data, b.data);
        assert_eq!(a.timing, b.timing);
    }
}
