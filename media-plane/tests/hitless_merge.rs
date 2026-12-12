//! `ByteMerge` under `MergePolicy::Hitless2022_7` over the two ST 2022-7
//! paths derived from a real ffmpeg RTP stream
//! (`private/fixtures/rtp/st2022-7/PROVENANCE.md`): the merged messages are
//! the source minus the five packets lost on both paths, each reported once.

use broadcast_core::damage::{DamageKind, Severity};
use broadcast_core::profile::Profile;
use broadcast_core::stage::Instant;
use bytes::Bytes;
use media_plane::{ByteMerge, MergeError, MergePolicy, SourceId};
use st2022::seamless::{MergeBounds, ReceiverClass, StreamClass};

const SOURCE: &str = "rtp/st2110-audio/l24-48k-st-2ch-1ms.dgrams";
const PATHS: [&str; 2] = ["rtp/st2022-7/path-a.dgrams", "rtp/st2022-7/path-b.dgrams"];
const LOST_ON_BOTH: [usize; 5] = [258, 649, 1040, 1431, 1822];
const PACKET_TIME_US: u64 = 1_000;
const PATH_B_DELAY_US: u64 = 4_000;
const HELD: usize = 64;

fn datagrams(rel: &str) -> Option<Vec<Bytes>> {
    let path = test_fixtures::require(rel, "hitless_merge")?;
    let bytes = std::fs::read(path).expect("fixture readable");
    let mut out = Vec::new();
    let mut rest = bytes.as_slice();
    while let [hi, lo, tail @ ..] = rest {
        let len = usize::from(u16::from_be_bytes([*hi, *lo]));
        out.push(Bytes::copy_from_slice(&tail[..len]));
        rest = &tail[len..];
    }
    Some(out)
}

fn seq(d: &[u8]) -> u16 {
    u16::from_be_bytes([d[2], d[3]])
}

fn bounds() -> MergeBounds {
    MergeBounds::for_profile(Profile::Device, ReceiverClass::A, StreamClass::Sbr)
        .with_max_held(HELD)
}

#[test]
fn two_paths_merge_to_the_source_minus_the_double_losses() {
    let Some(source) = datagrams(SOURCE) else {
        return;
    };
    let first = seq(&source[0]);
    let mut arrivals = Vec::new();
    for (path, rel) in PATHS.iter().enumerate() {
        let Some(packets) = datagrams(rel) else {
            return;
        };
        let delay = if path == 1 { PATH_B_DELAY_US } else { 0 };
        for d in packets {
            let index = u64::from(seq(&d).wrapping_sub(first));
            arrivals.push((index * PACKET_TIME_US + delay, path, d));
        }
    }
    arrivals.sort_by_key(|(t, _, _)| *t);

    let max_queued = bounds().max_waiting(PATHS.len()) + 1;
    let mut merge = ByteMerge::new(
        MergePolicy::Hitless2022_7 { bounds: bounds() },
        PATHS.len(),
        max_queued,
    )
    .unwrap();
    let mut merged = Vec::new();
    let mut damage = Vec::new();
    for (t, path, d) in arrivals {
        let now = Instant::from_micros(t);
        while let Some(due) = merge.next_deadline().filter(|due| *due <= now) {
            merge.on_deadline(due);
        }
        merge.feed(SourceId::new(path), d, now).unwrap();
        assert!(merge.len() <= max_queued);
        merged.extend(std::iter::from_fn(|| merge.poll()).map(|(d, _)| d));
        damage.extend(merge.take_damage());
    }
    merge.finish();
    merged.extend(std::iter::from_fn(|| merge.poll()).map(|(d, _)| d));
    damage.extend(merge.take_damage());

    let expected: Vec<Bytes> = source
        .iter()
        .enumerate()
        .filter(|(i, _)| !LOST_ON_BOTH.contains(i))
        .map(|(_, d)| d.clone())
        .collect();
    assert_eq!(merged.len(), expected.len());
    assert!(
        merged == expected,
        "merged stream must be the source minus the double losses"
    );
    assert_eq!(damage.len(), LOST_ON_BOTH.len(), "{damage:?}");
    assert!(
        damage
            .iter()
            .all(|d| d.kind() == DamageKind::MediaUnitDropped
                && d.severity() == Severity::Degraded
                && d.location().count() == Some(1))
    );
}

#[test]
fn a_hitless_merge_rejects_what_it_could_not_release_within_max_queued() {
    let mut merge = ByteMerge::new(
        MergePolicy::Hitless2022_7 { bounds: bounds() },
        2,
        bounds().max_waiting(2) + 1,
    )
    .unwrap();
    let packet = |seq: u16| {
        let mut d = vec![0x80, 97];
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&[0; 8]);
        Bytes::from(d)
    };
    let mut fed = 0;
    let mut seq = 0u16;
    let err = loop {
        match merge.feed(SourceId::new(0), packet(seq), Instant::ZERO) {
            Ok(()) => fed += 1,
            Err(e) => break e,
        }
        seq += 1;
    };
    assert!(matches!(err, MergeError::QueueFull { .. }), "{err:?}");
    assert!(fed > 0);
    assert!(merge.len() <= bounds().max_waiting(2) + 1);
}
