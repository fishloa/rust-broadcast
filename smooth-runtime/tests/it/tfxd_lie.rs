use smooth_runtime::{Output, SmoothClientConfig};

use crate::common::{Host, Reply, fixture, is_ended};

const FIRST_VIDEO: &str = "QualityLevels(64528)/Fragments(video=0)";
const SECOND_VIDEO: &str = "QualityLevels(64528)/Fragments(video=10000000)";
const THIRD_VIDEO: &str = "QualityLevels(64528)/Fragments(video=20000000)";

const TFXD_UUID: [u8; 16] = [
    0x6d, 0x1d, 0x9b, 0x05, 0x42, 0xd5, 0x44, 0xe6, 0x80, 0xe2, 0x14, 0x1d, 0xaf, 0xf7, 0x57, 0xb2,
];
const VERSION_AND_FLAGS: usize = 4;

fn config() -> SmoothClientConfig {
    SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

/// The committed `av` presentation with fragment `path` replaced.
fn host_with(path: &str, body: Vec<u8>) -> Host {
    let mut host = Host::new(config());
    host.serve_dir("av");
    host.route(path, vec![Reply::Body(body)]);
    host
}

/// Writes `absolute_time` into the fragment's `tfxd` (MS-SSTR 2.2.4.4,
/// `private/specs-verified/microsoft/isobmff/ms-sstr-tfxd-tfrf.md`).
fn set_tfxd(body: &mut [u8], absolute_time: u64) {
    let at = body
        .windows(TFXD_UUID.len())
        .position(|w| w == TFXD_UUID)
        .expect("the fragment carries a tfxd");
    let time = at + TFXD_UUID.len() + VERSION_AND_FLAGS;
    body[time..time + 8].copy_from_slice(&absolute_time.to_be_bytes());
}

/// Inserts a version-1 `tfdt` (ISO/IEC 14496-12:2026 §8.8.12) with
/// `base_media_decode_time` `base` after the fragment's `tfhd`, so the samples
/// decode from `base` instead of from the `moov`.
fn insert_tfdt(body: &mut Vec<u8>, base: u64) {
    let tfhd_end = 52;
    let mut box_bytes = Vec::with_capacity(20);
    box_bytes.extend_from_slice(&20u32.to_be_bytes());
    box_bytes.extend_from_slice(b"tfdt");
    box_bytes.push(1);
    box_bytes.extend_from_slice(&[0, 0, 0]);
    box_bytes.extend_from_slice(&base.to_be_bytes());
    body.splice(tfhd_end..tfhd_end, box_bytes);
    let moof = u32::from_be_bytes(body[0..4].try_into().unwrap()) + 20;
    body[0..4].copy_from_slice(&moof.to_be_bytes());
    let traf = u32::from_be_bytes(body[24..28].try_into().unwrap()) + 20;
    body[24..28].copy_from_slice(&traf.to_be_bytes());
    // `trun.data_offset` is relative to the `moof`'s first byte, which grew by 20.
    let trun = 52 + 20;
    let data_offset = i32::from_be_bytes(body[trun + 16..trun + 20].try_into().unwrap()) + 20;
    body[trun + 16..trun + 20].copy_from_slice(&data_offset.to_be_bytes());
}

fn video_dts(host: &Host) -> Vec<i64> {
    host.samples()
        .iter()
        .filter(|(t, _)| t.value() == 1)
        .map(|(_, s)| s.timing.and_then(|t| t.dts()).expect("dts"))
        .collect()
}

fn repairs(host: &Host) -> usize {
    host.outputs
        .iter()
        .filter(|o| {
            matches!(
                o,
                Output::Damage(d)
                    if d.kind() == broadcast_core::damage::DamageKind::TimelineRepaired
            )
        })
        .count()
}

/// MS-SSTR 2.2.4.4 `FragmentAbsoluteTime64` is the absolute timestamp of the
/// first sample of its fragment. A fragment that writes a time earlier than
/// the track already played (one second, not ten) must not move the track's
/// timeline backwards: the samples stay in order and the rewritten time is
/// reported as repaired damage.
#[test]
fn a_tfxd_that_moves_back_before_the_last_sample_is_repaired_and_reported() {
    let mut good = fixture(&format!("av/{SECOND_VIDEO}"));
    set_tfxd(&mut good, 1_000_000);

    let mut host = host_with(SECOND_VIDEO, good);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing after the lying tfxd: {video:?}"
    );
    assert!(
        video.iter().any(|&d| d >= 20_000_000),
        "the third fragment still plays at two seconds"
    );
    assert_eq!(
        repairs(&host),
        1,
        "the rewritten timestamp is reported as repaired"
    );
    // The manifest's c@t for this fragment is 10_000_000; it starts there,
    // not one tick past the last sample (9_600_001).
    assert!(
        !video.contains(&9_600_001),
        "not squeezed one tick past the last sample: {:?}",
        &video[24..video.len().min(31)]
    );
    assert!(video.contains(&10_000_000));
}

/// A fragment whose `tfdt` is relative (starts at 0) carries samples that
/// decode from 0; its `tfxd` says 10 s. The fragment still starts at the
/// manifest's c@t, and the samples are rebased on it.
#[test]
fn a_fragment_whose_tfdt_is_relative_starts_at_its_listed_time() {
    let mut relative = fixture(&format!("av/{SECOND_VIDEO}"));
    insert_tfdt(&mut relative, 0);

    let mut host = host_with(SECOND_VIDEO, relative);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing with a relative tfdt: {video:?}"
    );
    assert_eq!(video[0], 0, "the first fragment plays at its tfxd");

    assert!(video.contains(&20_000_000));
    assert!(
        !video.contains(&9_600_001),
        "a relative tfdt is not a lie and is not squeezed after the last sample"
    );
}

/// A restart that moves the live timeline back: after a `Discontinuity` the
/// timestamps may go back to the restarted timeline's own times; they are not
/// forced forward from the old timeline's last sample.
#[test]
fn a_restart_whose_times_go_back_plays_at_its_own_times() {
    const CHUNK_S: u64 = 2;
    const WINDOW: u64 = 3;
    let chunk = CHUNK_S * test_harness::smooth_live::TICKS_PER_SECOND;
    let restart = 300u64;
    let gained = u64::from(config().max_refresh_misses);
    let mut edges = (restart..restart + 40)
        .flat_map(|x| [x, x])
        .collect::<Vec<u64>>();
    edges.extend((10..30).flat_map(|x| [x, x]));
    let mut host = Host::new(config());
    for number in 0..340u64 {
        let start = number * chunk;
        for (stream, path) in [
            (0usize, "QualityLevels(64528)/Fragments(video="),
            (1usize, "QualityLevels(98429)/Fragments(audio="),
        ] {
            let body = test_harness::smooth_live::fragment(stream, start);
            host.route(&format!("{path}{start})"), vec![Reply::Body(body)]);
        }
    }
    let lists: Vec<Reply> = edges
        .iter()
        .map(|&edge| {
            let window = || (edge - WINDOW)..edge;
            let ranges = [window(), window()];
            let text = test_harness::smooth_live::manifest(&ranges, [CHUNK_S; 2], true);
            Reply::Body(text)
        })
        .collect();
    let count = lists.len();
    host.route("Manifest", lists);
    while host.count_requests("Manifest") < count {
        host.now = host.next_deadline().expect("a live client has a deadline");
        while host.step() {}
    }
    let marks = host
        .outputs
        .iter()
        .filter(|o| matches!(o, Output::Discontinuity))
        .count();
    assert_eq!(marks, 1, "one discontinuity marks the restart");
    // The first sample of a restarted chunk is at its own chunk time, on the
    // restarted grid, below the old timeline's samples.
    let restarted: Vec<i64> = host
        .outputs()
        .iter()
        .skip_while(|o| !matches!(o, Output::Discontinuity))
        .filter_map(|o| match o {
            Output::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
            _ => None,
        })
        .collect();
    assert!(
        restarted.len() >= 25,
        "the restarted chunks play at their own times: {} samples",
        restarted.len()
    );
    assert!(
        restarted
            .iter()
            .all(|&d| d < ((restart - 1) * chunk) as i64),
        "no restarted sample is forced past the old timeline's position: {:?}",
        restarted.iter().max()
    );
    assert_eq!(
        restarted.first().copied().unwrap_or(-1) % chunk as i64,
        0,
        "the restarted chunk starts at its own chunk time, not one tick past an old sample: {:?}",
        restarted.first()
    );
    let _ = gained;
}

/// A lie in the first fragment: its `tfxd` says an hour in the future, the
/// manifest says 0. The manifest's c@t is believed.
#[test]
fn a_tfxd_in_the_first_fragment_that_lies_an_hour_ahead_is_not_believed() {
    let mut lying = fixture(&format!("av/{FIRST_VIDEO}"));
    set_tfxd(&mut lying, 36_000_000_000);

    let mut host = host_with(FIRST_VIDEO, lying);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert_eq!(
        video[0], 0,
        "the first fragment starts at the manifest's c@t"
    );
    assert_eq!(video[1], 400_000, "the next sample follows 40 ms later");
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing: {video:?}"
    );
    assert!(
        video.iter().any(|&d| (20_000_000..21_000_000).contains(&d)),
        "the third fragment plays at two seconds, not an hour later"
    );
    assert_eq!(repairs(&host), 1, "the lying tfxd is reported as repaired");
}

/// A lie in a later fragment, an hour into the future while the manifest
/// says ten seconds: the manifest's c@t is believed, and the next fragment
/// still plays at twenty seconds.
#[test]
fn a_tfxd_an_hour_ahead_between_listed_fragments_is_not_believed() {
    let mut lying = fixture(&format!("av/{SECOND_VIDEO}"));
    set_tfxd(&mut lying, 10_000_000 + 36_000_000_000);

    let mut host = host_with(SECOND_VIDEO, lying);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing: {video:?}"
    );
    assert!(
        video.contains(&10_000_000),
        "the second fragment starts at its manifest time"
    );
    assert!(
        video.contains(&20_000_000),
        "the third fragment plays at its manifest time"
    );
    assert!(
        video.iter().all(|&d| d < 30_000_000),
        "no sample is placed an hour ahead: {:?}",
        video.iter().max()
    );
    assert_eq!(repairs(&host), 1, "the lying tfxd is reported as repaired");
}

/// One tick past the last sample is not a time: a fragment whose `tfxd`
/// equals the last sample's dts starts at its manifest c@t, not at last+1.
#[test]
fn a_tfxd_equal_to_the_last_sample_starts_at_its_listed_time() {
    let mut lying = fixture(&format!("av/{SECOND_VIDEO}"));
    set_tfxd(&mut lying, 9_600_000);

    let mut host = host_with(SECOND_VIDEO, lying);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing: {video:?}"
    );
    assert!(
        !video.contains(&9_600_001),
        "no time is invented one tick past the last sample: {:?}",
        &video[24..video.len().min(31)]
    );
    assert!(
        video.contains(&10_000_000),
        "it starts at the manifest's c@t"
    );
    assert!(video.contains(&20_000_000));
    assert_eq!(repairs(&host), 1);
}

/// The tfxd of a fragment is the first sample of its fragment (MS-SSTR
/// 2.2.4.4) and is written at the manifest's `c@t`; for the committed
/// `smooth/av` fixture the three fragments' tfxd are 0, 10 s and 20 s, and
/// each fragment starts at its `c@t` without repair.
#[test]
fn honest_fragments_start_at_their_listed_times_without_repair() {
    let mut host = Host::new(config());
    host.serve_dir("av");
    host.run_until(|o| o.iter().any(is_ended));
    let video = video_dts(&host);
    assert_eq!(
        video
            .iter()
            .step_by(25)
            .take(3)
            .copied()
            .collect::<Vec<_>>(),
        vec![0, 10_000_000, 20_000_000]
    );
    assert_eq!(repairs(&host), 0);
    let _ = THIRD_VIDEO;
}

/// A `tfxd` that differs from the manifest's `c@t` only by rounding (less
/// than half of one sample's duration: here 100 000 of the 400 000-tick
/// video sample) is not damage: real encoders round, and the fragment still
/// starts at the manifest's time.
#[test]
fn a_tfxd_rounded_within_half_a_sample_is_not_damage() {
    let mut rounded = fixture(&format!("av/{SECOND_VIDEO}"));
    set_tfxd(&mut rounded, 10_100_000);

    let mut host = host_with(SECOND_VIDEO, rounded);
    host.run_until(|o| o.iter().any(is_ended));

    let video = video_dts(&host);
    assert_eq!(
        repairs(&host),
        0,
        "a difference below half a sample is rounding, not damage"
    );
    assert!(
        video.contains(&10_000_000),
        "the fragment still starts at the manifest's c@t"
    );
    assert!(video.windows(2).all(|w| w[0] < w[1]));
}

/// A `tfxd` that differs from the manifest's `c@t` by more than half of one
/// sample's duration is reported as repaired damage.
#[test]
fn a_tfxd_more_than_half_a_sample_off_is_damage() {
    let mut off = fixture(&format!("av/{SECOND_VIDEO}"));
    set_tfxd(&mut off, 10_400_000);

    let mut host = host_with(SECOND_VIDEO, off);
    host.run_until(|o| o.iter().any(is_ended));

    assert_eq!(repairs(&host), 1, "a whole sample off is reported");
    let video = video_dts(&host);
    assert!(video.contains(&10_000_000), "manifest c@t still wins");
}
