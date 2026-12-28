use smooth_runtime::{Output, SmoothClientConfig};

use crate::common::{Host, Reply, fixture, is_ended};

const SECOND_VIDEO: &str = "QualityLevels(64528)/Fragments(video=10000000)";

/// MS-SSTR 2.2.4.4 `FragmentAbsoluteTime64` is the absolute timestamp of the
/// first sample of its fragment. A fragment that writes a time earlier than
/// the track already played (one second, not ten) must not move the track's
/// timeline backwards: the samples stay in order and the rewritten time is
/// reported as repaired damage.
#[test]
fn a_tfxd_that_moves_back_before_the_last_sample_is_repaired_and_reported() {
    let mut good = fixture(&format!("av/{SECOND_VIDEO}"));
    let at = good
        .windows(16)
        .position(|w| {
            w == [
                0x6d, 0x1d, 0x9b, 0x05, 0x42, 0xd5, 0x44, 0xe6, 0x80, 0xe2, 0x14, 0x1d, 0xaf, 0xf7,
                0x57, 0xb2,
            ]
        })
        .expect("the fixture carries a tfxd");
    let time = at + 16 + 4;
    assert_eq!(
        u64::from_be_bytes(good[time..time + 8].try_into().unwrap()),
        10_000_000
    );
    good[time..time + 8].copy_from_slice(&1_000_000u64.to_be_bytes());

    let mut host = Host::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        test_harness::isobmff_limits(),
        (test_harness::limits::smooth_tuning())
            .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));
    host.serve_dir("av");
    host.route(SECOND_VIDEO, vec![Reply::Body(good)]);
    host.run_until(|o| o.iter().any(is_ended));

    let video: Vec<i64> = host
        .samples()
        .iter()
        .filter(|(t, _)| t.value() == 1)
        .map(|(_, s)| s.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    assert!(
        video.windows(2).all(|w| w[0] < w[1]),
        "dts stays strictly increasing after the lying tfxd: {video:?}"
    );
    assert!(
        video.iter().any(|&d| d >= 20_000_000),
        "the third fragment still plays at two seconds"
    );
    let repaired = host.has(|o| match o {
        Output::Damage(d) => d.kind() == broadcast_core::damage::DamageKind::TimelineRepaired,
        _ => false,
    });
    assert!(repaired, "the rewritten timestamp is reported as repaired");
}
