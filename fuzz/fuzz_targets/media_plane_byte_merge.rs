#![no_main]

use broadcast_core::profile::Profile;
use broadcast_core::stage::Instant;
use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use media_plane::{ByteMerge, MergePolicy, SourceId};
use st2022::seamless::{MergeBounds, ReceiverClass, StreamClass};
use std::time::Duration;

// `ByteMerge` (media-plane step 3f acceptance): the one place N byte sources
// reduce to one stream in the byte layer, and this project's
// unbounded-allocation incidents have all been in code eating remote input
// directly -- exactly what `feed()` does here. Drive an arbitrary
// interleaving of `feed`/`poll`/`on_deadline`/`take_damage`/`finish` under
// `FirstArrival`, `Failover` and `Hitless2022_7` (fed RTP headers), with fuzzer-chosen (and deliberately sometimes out-of-range)
// source ids, and assert the output queue never exceeds the `max_queued`
// bound it was constructed with -- a bound violation here would be the same
// failure class as those four earlier incidents.
fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }
    let num_sources = (data[0] % 4) as usize + 1;
    let mut max_queued = (data[1] % 32) as usize + 1;
    let policy = match data[2] % 3 {
        0 => MergePolicy::FirstArrival,
        1 => MergePolicy::Failover {
            primary: SourceId::new(0),
            secondary: SourceId::new((data[3] as usize) % num_sources),
            silence_timeout: Duration::from_millis(data[3] as u64 + 1),
        },
        _ => {
            let max_held = (data[3] % 8) as usize + 1;
            max_queued += 2 * max_held + 3;
            MergePolicy::Hitless2022_7 {
                bounds: MergeBounds::for_profile(
                    Profile::Embedded,
                    ReceiverClass::A,
                    StreamClass::Sbr,
                )
                .with_max_skew(Duration::from_micros(data[3] as u64 * 7))
                .with_max_held(max_held),
            }
        }
    };

    // Both counts are at least 1 here, so the typed zero rejection cannot fire.
    let mut merge = ByteMerge::new(policy, num_sources, max_queued).expect("counts are in range");
    let mut ts = 0u64;
    for rec in data[4..].chunks(6) {
        if rec.len() < 2 {
            break;
        }
        // Deliberately allow `source` to land one past `num_sources - 1` so
        // `MergeError::UnknownSource` is exercised too, not just in-range
        // sources.
        let source = SourceId::new((rec[1] as usize) % (num_sources + 1));
        ts = ts.wrapping_add(1 + rec.get(2).copied().unwrap_or(0) as u64);
        match rec[0] % 4 {
            0 => {
                // An RTP fixed header whose sequence number and timestamp the
                // record chooses, so the hitless merger sees real copies,
                // holes and wraps; a short record stays a non-RTP message.
                let field = |i: usize| rec.get(i).copied().unwrap_or(0);
                let message = if rec.len() < 4 {
                    Bytes::copy_from_slice(&rec[2..])
                } else {
                    let mut d = vec![0x80, 97, field(3), field(4), 0, 0, field(5), 0];
                    d.extend_from_slice(&[0x12, 0x34, 0x56, 0x78 ^ (field(0) & 1)]);
                    Bytes::from(d)
                };
                let _ = merge.feed(source, message, Instant::from_nanos(ts));
            }
            1 => {
                let _ = merge.poll();
            }
            2 => merge.on_deadline(Instant::from_nanos(ts)),
            _ => {
                let _ = merge.take_damage();
                if field_is_odd(rec) {
                    merge.finish();
                }
            }
        }
        assert!(
            merge.len() <= max_queued,
            "ByteMerge output queue exceeded its constructed bound"
        );
    }
});

fn field_is_odd(rec: &[u8]) -> bool {
    rec.get(1).is_some_and(|b| b % 2 == 1)
}
